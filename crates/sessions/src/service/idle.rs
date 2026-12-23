//! Idle-release grace: settled-work predicates and the release decision.

use std::{
    sync::{TryLockError, atomic::Ordering},
    time::{Duration, Instant},
};

use octarium_agent_protocol::ExitReason;
use octarium_api::{BackendError, ErrorCode, identity::RuntimeLease};
use octarium_domain::SessionId;

use super::{AgentRuntimeHost, IdleRelease, RuntimeService};
use crate::runtime::AgentStatus;

impl<A: AgentRuntimeHost + 'static> RuntimeService<A> {
    fn settled_work_pending(&self, id: &SessionId) -> bool {
        self.sessions.get(id).is_none_or(|owned| {
            owned.has_active_work
                || owned.host.pending_prompt.is_some()
                || owned.host.pending_settings.is_some()
                || owned.host.pending_settings_deadline.is_some()
                || owned.host.start_token.is_some()
                || owned.host.start_retry.is_some()
                || owned.host.queue_control_deadline.is_some()
                || owned.host.history_refresh
                || owned.host.recovering_history
                || owned.host.abort_after_clear.is_some()
                || owned.host.pending.values().any(|receipt| {
                    matches!(
                        receipt.kind.as_str(),
                        "prompt"
                            | "bash"
                            | "clear_queue"
                            | "resume_queue"
                            | "abort"
                            | "set_model"
                            | "set_thinking_level"
                            | "get_state"
                            | "get_available_models"
                            | "get_available_thinking_levels"
                            | "get_entries"
                    )
                })
        }) || self.retiring_starts.contains_key(id)
            || self
                .dispatch_jobs
                .values()
                .any(|job| &job.lease.session.session == id)
    }

    pub fn settled_idle_candidate(
        &mut self,
        id: &SessionId,
        now: Instant,
        grace: Duration,
    ) -> bool {
        if self.settled_work_pending(id) {
            if let Some(owned) = self.sessions.get_mut(id) {
                owned.host.idle_since = None;
            }
            return false;
        }
        !self.retiring
            && self.extension_lifecycle_open(id)
            && self.sessions.get(id).is_some_and(|owned| {
                owned
                    .host
                    .idle_since
                    .is_some_and(|since| now.saturating_duration_since(since) >= grace)
            })
    }

    pub fn note_settled(&mut self, lease: &RuntimeLease, now: Instant) -> Result<(), BackendError> {
        self.validate_lease(lease)?;
        let id = &lease.session.session;
        if self.retiring || !self.extension_lifecycle_open(id) {
            return Err(BackendError::new(
                ErrorCode::Stopping,
                "settled lifecycle is closed",
            ));
        }
        if self.settled_work_pending(id) {
            self.sessions
                .get_mut(id)
                .expect("retained lease")
                .host
                .idle_since = None;
            return Err(BackendError::new(
                ErrorCode::Busy,
                "semantic work blocks settlement",
            ));
        }
        self.sessions
            .get_mut(id)
            .expect("retained lease")
            .host
            .idle_since = Some(now);
        Ok(())
    }

    pub fn try_release_settled(
        &mut self,
        lease: &RuntimeLease,
        now: Instant,
        grace: Duration,
    ) -> Result<Option<IdleRelease>, BackendError> {
        self.validate_lease(lease)?;
        let id = &lease.session.session;
        if self.retiring || !self.extension_lifecycle_open(id) {
            return Err(BackendError::new(
                ErrorCode::Stopping,
                "settled lifecycle is closed",
            ));
        }
        if self.settled_work_pending(id) {
            self.sessions
                .get_mut(id)
                .expect("retained lease")
                .host
                .idle_since = None;
            return Ok(None);
        }
        let Some(since) = self.sessions[id].host.idle_since else {
            return Ok(None);
        };
        if now.saturating_duration_since(since) < grace {
            return Ok(None);
        }
        // Current batch tails and outstanding poll ownership defer admission.
        // An empty claimed batch leaves no poll in flight for this maintenance
        // turn; future periodic polls cannot permanently starve settlement.
        if self.bounded_drain_gate()
            || self.poll_in_flight
            || !self.poll_batch.is_empty()
            || !self.events.is_empty()
            || self.event_wake_epoch.load(Ordering::SeqCst) != self.drained_event_epoch
        {
            return Ok(None);
        }
        self.release_capacity(1)?;
        let runtime = self.runtime.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => {
                BackendError::new(ErrorCode::Busy, "settled runtime is contended")
            }
            TryLockError::Poisoned(_) => {
                BackendError::new(ErrorCode::WorkerFailed, "settled runtime is poisoned")
            }
        })?;
        match runtime.status(id) {
            AgentStatus::Running { generation } if generation == lease.generation => {}
            AgentStatus::Running { .. } => {
                return Err(BackendError::new(
                    ErrorCode::StaleGeneration,
                    "settled generation was replaced",
                ));
            }
            AgentStatus::Stopping { .. } => {
                return Err(BackendError::new(
                    ErrorCode::Stopping,
                    "settled runtime is stopping",
                ));
            }
            AgentStatus::NotRunning => {
                return Err(BackendError::new(
                    ErrorCode::NotRunning,
                    "settled runtime disappeared",
                ));
            }
        }
        let owned = self.sessions.get_mut(id).expect("retained lease");
        owned.host.idle_release_generation = Some(lease.generation);
        owned.pending_exit_reason = Some(ExitReason::IdleRetirement);
        drop(runtime);
        self.stop_generation(id.clone(), lease.generation);
        Ok(Some(IdleRelease {
            session_id: id.clone(),
            generation: lease.generation,
        }))
    }

    /// Releases attached runtimes that have remained settled and idle for at
    /// least `grace`. Resources remain open; only their process attachment is
    /// detached. A contended shared runtime mutex defers work to a later tick
    /// without losing the original idle timestamp.
    pub fn tick_idle(&mut self, now: Instant, grace: Duration) -> Vec<IdleRelease> {
        if self.retiring {
            return Vec::new();
        }
        let mut candidates = Vec::new();
        for (id, owned) in &mut self.sessions {
            let idle = !owned.has_active_work
                && owned.close_open
                && owned.host.queue_control_deadline.is_none()
                && owned.generation.is_some()
                && owned.host.pending_settings.is_none()
                && !owned.host.pending.values().any(|p| {
                    matches!(
                        p.kind.as_str(),
                        "set_model"
                            | "set_thinking_level"
                            | "get_available_models"
                            | "get_available_thinking_levels"
                    )
                });
            if !idle {
                owned.host.idle_since = None;
                continue;
            }
            let generation = owned.generation.expect("idle requires a generation");
            // A later quiet tick must not reuse an earlier settlement timestamp.
            let since = owned.host.idle_since.get_or_insert(now);
            if now.saturating_duration_since(*since) >= grace
                && owned.host.idle_release_generation.is_none()
            {
                candidates.push((id.clone(), generation));
            }
        }
        let mut releases = Vec::new();
        for (id, generation) in candidates {
            // Never block on the runtime mutex: leave the idle timer and retry
            // this generation on the next tick.
            if self.runtime.try_lock().is_err() {
                continue;
            }
            let still_matches = self.sessions.get(&id).is_some_and(|owned| {
                owned.generation == Some(generation)
                    && !owned.has_active_work
                    && owned.close_open
                    && owned.host.idle_release_generation.is_none()
            });
            if !still_matches {
                continue;
            }
            if let Some(owned) = self.sessions.get_mut(&id) {
                owned.host.idle_release_generation = Some(generation);
            }
            self.stop_generation(id.clone(), generation);
            releases.push(IdleRelease {
                session_id: id,
                generation,
            });
        }
        releases
    }

    /// Clears an idle-release marker once its matching generation is observed
    /// released. The panel and conversation remain retained.
    pub fn finish_idle_release(&mut self, id: &SessionId, generation: u64) {
        if let Some(owned) = self.sessions.get_mut(id)
            && owned.host.idle_release_generation == Some(generation)
        {
            owned.host.idle_release_generation = None;
            owned.host.idle_since = None;
            owned.host.abort_after_clear = None;
            owned.host.recovering_history = false;
        }
    }
}
