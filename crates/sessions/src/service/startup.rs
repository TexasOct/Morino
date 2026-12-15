//! Start reservation, worker launch, completion matching and bounded startup retries.

use std::{path::PathBuf, sync::Arc, time::Instant};

use octarium_agent_protocol::RecordedSelection;

use super::{
    ExecutionFeedback, ExecutionReady, MAX_START_RETRIES, ProducerResult, PromptFailure,
    RetiringStart, RuntimeAdapter, RuntimeService, START_TIMEOUT, StartAttemptFailure,
    StartAttemptObservation, StartDelivery, StartOutcome,
};
use crate::{domain::SessionId, runtime::RuntimeStatus};

impl<A: RuntimeAdapter + 'static> RuntimeService<A> {
    /// Requests the session's runtime start without doing filesystem or process
    /// work on the caller's thread. Success covers both a newly scheduled start
    /// and an already-attached generation.
    ///
    /// `selection` is the recorded model/thinking context captured at the point
    /// the first prompt is actually sent. It is threaded into the start argv so
    /// the session is never started from an earlier, unselected state.
    pub fn ensure_runtime(
        &mut self,
        id: &SessionId,
        selection: RecordedSelection,
    ) -> Result<ExecutionReady, ExecutionFeedback> {
        let result = self.ensure_runtime_inner(id, selection);
        self.log_lifecycle();
        result
    }

    fn ensure_runtime_inner(
        &mut self,
        id: &SessionId,
        selection: RecordedSelection,
    ) -> Result<ExecutionReady, ExecutionFeedback> {
        if self.release_in_flight(id) {
            return Err(ExecutionFeedback::Stopping);
        }
        if self.queue_control_pending(id) {
            return Err(ExecutionFeedback::Busy);
        }
        let Some(owned) = self.sessions.get(id) else {
            return Err(ExecutionFeedback::NotOpen);
        };
        if owned.host.quarantined.is_some() || self.retiring_starts.contains_key(id) {
            return Err(ExecutionFeedback::Stopping);
        }
        if !owned.close_open {
            return Err(ExecutionFeedback::Stopping);
        }
        if owned
            .host
            .pending_prompt
            .as_ref()
            .is_some_and(|p| owned.prompt_ready != Some(p.version))
        {
            // Other commands cannot capture pre-read selection or authorize this slot.
            return Err(ExecutionFeedback::Starting);
        }
        if let Some(fresh) = &owned.fresh_start
            && (selection != fresh.selection
                || owned.native.is_some()
                || owned.native_identity.is_some())
        {
            return Err(ExecutionFeedback::StartFailed(
                "fresh startup selection or source changed".into(),
            ));
        }
        if owned.generation.is_some() {
            return Ok(ExecutionReady::Attached);
        }
        if owned.host.start_token.is_some() {
            // A duplicate request during startup must not spawn a second process.
            return Ok(ExecutionReady::Starting);
        }
        if owned.native.is_some() && !self.explicit_resume_allowed(id) {
            return Err(ExecutionFeedback::Unsupported {
                capability: octarium_agent_protocol::Capability::SavedHistory,
            });
        }
        // Exhaustion cannot reuse an earlier worker's token or touch an unsent
        // selection/runtime while deciding whether another start can be owned.
        let token = self.next_start_token.checked_add(1).ok_or_else(|| {
            ExecutionFeedback::StartFailed("runtime startup identity exhausted".into())
        })?;
        let needs_attempt = self.sessions[id]
            .start_attempt
            .as_ref()
            .is_none_or(|attempt| attempt.terminal.is_some());
        if needs_attempt {
            let identity = self.next_start_attempt.checked_add(1).ok_or_else(|| {
                ExecutionFeedback::StartFailed("runtime startup attempt identity exhausted".into())
            })?;
            self.next_start_attempt = identity;
            if let Some(logger) = &self.logger {
                logger.emit(
                    &crate::instrumentation::START_REQUESTED,
                    &crate::instrumentation::start_context(
                        logger,
                        &self.service,
                        &owned.workspace,
                        &id.0,
                        identity,
                    ),
                    |f| {
                        f.unsigned("attempt", identity);
                        f.boolean("model_selection_present", selection.model.is_some());
                        f.boolean("thinking_selection_present", selection.thinking.is_some());
                        f.boolean("saved_session_present", owned.native.is_some());
                    },
                );
            }
            let attempt_before = owned.recovery_attempts;
            if !self.retiring {
                self.emit_runtime_lifecycle(
                    &crate::instrumentation::RUNTIME_CONNECTION_STARTED,
                    id,
                    None,
                    None,
                    if attempt_before > 0 {
                        "recovering"
                    } else {
                        "connecting"
                    },
                    "none",
                    "started",
                    (attempt_before > 0).then_some(attempt_before),
                );
            }
            let owned = self.sessions.get_mut(id).expect("open session");
            owned.start_attempt = Some(StartAttemptObservation {
                started: Instant::now(),
                logged: false,
                phase: "unknown",
                reason: "unknown",
                identity,
                worker_token: None,
                terminal: None,
            });
        }
        let selection = self
            .sessions
            .get_mut(id)
            .expect("open session")
            .startup_selection
            .get_or_insert(selection)
            .clone();

        // Read only the runtime status on the caller's thread, through try_lock.
        // An already-running process is attached instead of restarted; all
        // potentially blocking start work stays on a worker. A contended lock
        // arms a bounded retry instead of stalling the caller's thread.
        let generation = match self.lock_runtime_ui().map(|runtime| runtime.status(id)) {
            Ok(status) => status,
            Err(ExecutionFeedback::Busy) => {
                if let Some(owned) = self.sessions.get_mut(id) {
                    owned.host.start_retry.get_or_insert(0);
                }
                return Err(ExecutionFeedback::Busy);
            }
            Err(error) => {
                if let Some(attempt) = self
                    .sessions
                    .get_mut(id)
                    .and_then(|owned| owned.start_attempt.as_mut())
                {
                    attempt.terminal = Some(Err(StartAttemptFailure::Refused(error.clone())));
                }
                return Err(error);
            }
        };
        let generation = match generation {
            RuntimeStatus::Running { generation } => Some(generation),
            RuntimeStatus::Stopping { .. } => {
                if let Some(attempt) = self
                    .sessions
                    .get_mut(id)
                    .and_then(|owned| owned.start_attempt.as_mut())
                {
                    attempt.terminal = Some(Err(StartAttemptFailure::Refused(
                        ExecutionFeedback::Stopping,
                    )));
                }
                return Err(ExecutionFeedback::Stopping);
            }
            RuntimeStatus::NotRunning => None,
        };
        if let Some(generation) = generation
            && self.stops.contains_key(&(id.clone(), generation))
        {
            // A lagging status is not authority to revive an exact retired generation.
            return self
                .attach_started_runtime(id, generation)
                .map(|()| ExecutionReady::Attached);
        }
        if let Some(generation) = generation.filter(|generation| {
            self.sessions[id].generation == Some(*generation)
                && self.sessions[id].native_identity.is_some()
        }) {
            self.attach_started_runtime(id, generation)?;
            return Ok(ExecutionReady::Attached);
        }

        self.next_start_token = token;
        let workspace_root = PathBuf::from(&self.sessions[id].workspace_root);
        let native = self.sessions[id].native.clone();
        let fresh_membership_epoch = self.sessions[id]
            .fresh_start
            .as_ref()
            .map(|fresh| fresh.epoch);
        let session_root = self
            .session_storage_root(id, &workspace_root)
            .map_err(|error| ExecutionFeedback::StartFailed(error.to_string()))?;
        let runtime = Arc::clone(&self.runtime);
        let tx = self.start_tx.clone();
        let wake = self.worker_wake.clone();
        let start_session_id = id.clone();
        let log_identity = self.logger.as_ref().map(|logger| {
            crate::instrumentation::service_context(
                logger,
                &self.service,
                Some(&self.sessions[id].workspace),
                Some(&id.0),
            )
        });
        let agents = self.agents.clone();
        let preparation = octarium_agent_protocol::StartPreparation {
            permission_consumer: self.permission_consumer.clone(),
            event_ready_wake: None,
            logger: self.logger.clone(),
            identity: log_identity.clone(),
        };
        let Some(owned) = self.sessions.get_mut(id) else {
            return Err(ExecutionFeedback::NotOpen);
        };
        if !owned
            .host
            .reserve_start(token, Instant::now() + START_TIMEOUT)
        {
            if let Some(attempt) = &mut owned.start_attempt {
                attempt.terminal = Some(Err(StartAttemptFailure::Refused(
                    ExecutionFeedback::Stopping,
                )));
            }
            return Err(ExecutionFeedback::Stopping);
        }
        if let Some(attempt) = &mut owned.start_attempt {
            attempt.worker_token = Some(token);
        }
        // A fresh start clears the previous retry count; only a contended
        // supervisor re-arms it.
        owned.host.start_retry = None;
        let mut producer = match self.producer() {
            Ok(producer) => producer,
            Err(error) => {
                // No job was issued. Undo only this unscheduled reservation;
                // producer failure and all real obligations remain retained.
                if let Some(owned) = self.sessions.get_mut(id) {
                    owned.host.finish_start(token);
                    if let Some(attempt) = &mut owned.start_attempt {
                        attempt.terminal =
                            Some(Err(StartAttemptFailure::Failed(error.to_string())));
                    }
                }
                return Err(ExecutionFeedback::StartFailed(error.to_string()));
            }
        };
        self.workers.spawn(Box::new(move || {
            let mut phase = "resolve";
            let mut reason = "io";
            let mut exit_reason: Option<octarium_agent_protocol::ExitReason> = None;
            let result = std::fs::create_dir_all(&session_root)
                .map_err(|error| {
                    exit_reason = Some(octarium_agent_protocol::ExitReason::StartupFailed);
                    error.to_string()
                })
                .and_then(|()| {
                    phase = "connection";
                    reason = "worker_failed";
                    let request = octarium_agent_protocol::AgentLaunchRequest {
                        fresh_membership_epoch,
                        session: start_session_id.clone(),
                        workspace: workspace_root.clone(),
                        storage_root: Some(session_root.clone()),
                        resume: native.clone(),
                        selection: selection.clone(),
                    };
                    // A slow handshake runs before the runtime writer lock, so
                    // other sessions keep sending and stopping meanwhile.
                    let prepared = agents
                        .as_ref()
                        .and_then(|agents| agents.prepare_start(&request, preparation.clone()));
                    let mut runtime = runtime.lock().map_err(|_| {
                        exit_reason = Some(octarium_agent_protocol::ExitReason::WorkerFailed);
                        "runtime supervisor lock is poisoned".to_owned()
                    })?;
                    match runtime.status(&start_session_id) {
                        RuntimeStatus::Stopping { .. } => Err("runtime is stopping".to_owned()),
                        RuntimeStatus::Running { .. } if fresh_membership_epoch.is_some() => {
                            Err("fresh startup cannot adopt an existing generation".to_owned())
                        }
                        RuntimeStatus::Running { .. } | RuntimeStatus::NotRunning => {
                            if let Some(context) = log_identity {
                                runtime.bind_session_identity(&start_session_id, context);
                            }
                            match prepared {
                                Some(Ok(prepared)) => runtime.install_start(request, prepared),
                                Some(Err(error)) => Err(error),
                                None => runtime.start(request),
                            }
                        }
                        .map_err(|error| {
                            match &error {
                                octarium_agent_protocol::AgentStartError::Transport {
                                    phase: actual_phase,
                                    reason: actual_reason,
                                    ..
                                } => {
                                    phase = actual_phase;
                                    reason = actual_reason;
                                    exit_reason = Some(match *actual_reason {
                                        "timeout" => {
                                            octarium_agent_protocol::ExitReason::StartupTimeout
                                        }
                                        "auth_required" => {
                                            octarium_agent_protocol::ExitReason::AuthenticationRequired
                                        }
                                        "protocol" => {
                                            octarium_agent_protocol::ExitReason::ProtocolFailure
                                        }
                                        "transport_closed" => {
                                            octarium_agent_protocol::ExitReason::TransportClosed
                                        }
                                        "backpressure" => {
                                            octarium_agent_protocol::ExitReason::BackpressureExceeded
                                        }
                                        "worker_failed" => {
                                            octarium_agent_protocol::ExitReason::WorkerFailed
                                        }
                                        _ => octarium_agent_protocol::ExitReason::StartupFailed,
                                    });
                                }
                                octarium_agent_protocol::AgentStartError::InvalidResume {
                                    ..
                                } => {
                                    phase = "adoption";
                                    reason = "invalid_resume";
                                    exit_reason =
                                        Some(octarium_agent_protocol::ExitReason::ProtocolFailure);
                                }
                                octarium_agent_protocol::AgentStartError::Stopping { .. } => {
                                    phase = "adoption";
                                    reason = "stopping";
                                }
                                octarium_agent_protocol::AgentStartError::Capacity { .. } => {
                                    phase = "adoption";
                                    reason = "capacity";
                                    exit_reason =
                                        Some(octarium_agent_protocol::ExitReason::StartupFailed);
                                }
                                _ => {
                                    phase = "unknown";
                                    reason = "unknown";
                                    exit_reason =
                                        Some(octarium_agent_protocol::ExitReason::StartupFailed);
                                }
                            }
                            error.to_string()
                        }),
                    }
                });
            producer.submitted = tx
                .send(ProducerResult {
                    id: producer.id,
                    value: StartDelivery {
                        phase,
                        reason,
                        exit_reason,
                        outcome: StartOutcome {
                            session_id: start_session_id,
                            token,
                            result,
                        },
                    },
                })
                .is_ok();
            if producer.submitted
                && let Some(wake) = wake
            {
                // Even an empty completion needs one wake: its token may have
                // been consumed before the result arrived.
                wake();
            }
            drop(runtime);
            drop(producer);
        }));
        Ok(ExecutionReady::Starting)
    }

    /// Attaches a worker-accepted generation after matching its token against
    /// the still-open identity. This is the single attach point per generation.
    pub fn attach_started_runtime(
        &mut self,
        id: &SessionId,
        generation: u64,
    ) -> Result<(), ExecutionFeedback> {
        self.revoke_reserved_prompt(id);
        let prior_recovery_attempts = self.sessions.get(id).map_or(0, |o| o.recovery_attempts);
        let Some(owned) = self.sessions.get_mut(id) else {
            return Err(ExecutionFeedback::NotOpen);
        };
        if !owned.close_open {
            return Err(ExecutionFeedback::Stopping);
        }
        if owned.fresh_start.is_some() {
            return Err(ExecutionFeedback::StartFailed(
                "fresh generation requires its original start outcome".into(),
            ));
        }
        // A lagging adapter status or a late start result cannot reattach a
        // generation whose exact retirement already has a retained record.
        if self.stops.contains_key(&(id.clone(), generation)) {
            if let Some(attempt) = &mut owned.start_attempt
                && attempt.terminal.is_none()
            {
                attempt.terminal = Some(Err(StartAttemptFailure::Refused(
                    ExecutionFeedback::Stopping,
                )));
            }
            return Err(ExecutionFeedback::Stopping);
        }
        if let Some(token) = owned.host.start_token {
            owned.host.finish_start(token);
        }
        owned.host.start_retry = None;
        owned.startup_selection = None;
        owned.host.idle_since = None;
        owned.host.idle_release_generation = None;
        if owned.generation != Some(generation) {
            owned.prompt_input = None;
            owned.prompt_settings_ready = None;
            owned.dispatch_settings = None;
            if let Some((_, gate)) = owned.queue_dispatch_gate.take() {
                gate.set_authority(None, false);
            }
        }
        owned.generation = Some(generation);
        owned.last_exit_reason = None;
        owned.pending_exit_reason = None;
        owned.recovery_exhausted = false;
        owned.recovery_next_at = None;
        owned.had_work_at_exit = false;
        owned.attached_at = Some(Instant::now());
        if let Some(attempt) = &mut owned.start_attempt
            && attempt.terminal.is_none()
        {
            attempt.terminal = Some(Ok(generation));
        }
        self.emit_runtime_lifecycle(
            &crate::instrumentation::RUNTIME_CONNECTION_READY,
            id,
            None,
            Some(generation),
            "ready",
            "none",
            "ready",
            (prior_recovery_attempts > 0).then_some(prior_recovery_attempts),
        );
        if prior_recovery_attempts > 0 {
            self.emit_runtime_lifecycle(
                &crate::instrumentation::RUNTIME_RECOVERY_COMPLETED,
                id,
                None,
                Some(generation),
                "ready",
                "none",
                "completed",
                Some(prior_recovery_attempts),
            );
        }
        // A first prompt (or rename intent) held while the start was in flight is
        // delivered exactly once now that a generation is attached. Delivery is
        // best-effort: a refusal leaves the intent in place and records feedback
        // rather than dropping it or fabricating an accepted receipt.
        self.flush_deferred_prompt(id);
        Ok(())
    }

    /// Resolves one asynchronous start result. Stale successful starts are
    /// stopped on a worker, never attached or left running without an owner.
    pub fn apply_start_outcome(&mut self, outcome: StartOutcome) {
        self.mark_bounded_poll_ready();
        self.apply_start_outcome_inner(outcome);
        self.log_lifecycle();
    }

    fn apply_start_outcome_inner(&mut self, outcome: StartOutcome) {
        let id = outcome.session_id;
        let retiring =
            self.retiring_starts.get(&id).copied() == Some(RetiringStart::Pending(outcome.token));
        let matches_request = self
            .sessions
            .get(&id)
            .is_some_and(|owned| owned.host.start_token == Some(outcome.token));
        let eligible = matches_request
            && !retiring
            && self.sessions.get(&id).is_some_and(|owned| {
                owned.host.quarantined.is_none() && owned.close_open && owned.generation.is_none()
            });
        if let Some(owned) = self.sessions.get_mut(&id)
            && matches_request
        {
            if !eligible
                && let Some(attempt) = &mut owned.start_attempt
                && attempt.worker_token == Some(outcome.token)
                && attempt.terminal.is_none()
            {
                attempt.terminal = Some(Err(StartAttemptFailure::Retired));
            }
            owned.host.finish_start(outcome.token);
        }
        match outcome.result {
            Ok(started) if eligible => {
                let generation = started.generation;
                // Do not replace recovery identity when the generation cannot attach.
                if !self.stops.contains_key(&(id.clone(), generation))
                    && let Some(owned) = self.sessions.get_mut(&id)
                {
                    owned.fresh_start = None;
                    owned.native = Some(started.native.locator.clone());
                    owned.native_identity = Some(started.native);
                    owned.negotiated_recovery = started.negotiated_recovery;
                }
                if self.attach_started_runtime(&id, generation).is_err()
                    && self
                        .stops
                        .get(&(id.clone(), generation))
                        .is_none_or(|operation| operation.result.is_none())
                {
                    // Share an outstanding exact stop. A retained terminal
                    // record cannot provide another acknowledgement to reap a
                    // newly created retirement tombstone.
                    self.retiring_starts
                        .insert(id.clone(), RetiringStart::Stopping(generation));
                    self.stop_generation(id, generation);
                }
            }
            Ok(ref started)
                if !retiring
                    && self
                        .sessions
                        .get(&id)
                        .is_some_and(|owned| owned.generation == Some(started.generation)) => {}
            Ok(started) => {
                let generation = started.generation;
                // A superseded or post-close start created a process nobody
                // owns. Stop exactly that generation.
                let replacement_attached = self
                    .sessions
                    .get(&id)
                    .is_some_and(|owned| owned.generation.is_some());
                let already_reaped = self
                    .stops
                    .get(&(id.clone(), generation))
                    .is_some_and(|operation| matches!(operation.result, Some(Ok(()))));
                if !replacement_attached && (retiring || matches_request) {
                    if already_reaped {
                        if retiring {
                            self.retiring_starts.remove(&id);
                        }
                    } else {
                        self.retiring_starts
                            .insert(id.clone(), RetiringStart::Stopping(generation));
                    }
                } else if replacement_attached && retiring {
                    self.retiring_starts.remove(&id);
                }
                // Preserve an expired attempt's original failure. Only a
                // successful exact stop proves this old generation reaped;
                // pending or uncertain retirement keeps its custody.
                if !already_reaped {
                    self.stop_generation(id, generation);
                }
            }
            Err(message) if matches_request => self.fail_start(&id, message),
            Err(_) => {
                if retiring {
                    self.retiring_starts.remove(&id);
                }
            }
        }
    }

    pub(super) fn fail_start(&mut self, id: &SessionId, message: String) {
        let Some(owned) = self.sessions.get_mut(id) else {
            return;
        };
        let exit_reason = owned
            .pending_exit_reason
            .take()
            .unwrap_or(octarium_agent_protocol::ExitReason::StartupFailed);
        let had_work = owned.had_work_at_exit
            || owned.host.pending_prompt.is_some()
            || owned.host.pending_settings.is_some();
        owned.last_exit_reason = Some(exit_reason);
        owned.host.last_feedback = Some(ExecutionFeedback::StartFailed(message.clone()));
        owned.host.start_retry = None;
        owned.generation = None;
        let scheduled_recovery = self.schedule_recovery_after_failure(id, exit_reason, had_work);
        let exhausted = self
            .sessions
            .get(id)
            .is_some_and(|owned| owned.recovery_exhausted);
        let attempts = self
            .sessions
            .get(id)
            .map_or(0, |owned| owned.recovery_attempts);
        self.emit_runtime_lifecycle(
            &crate::instrumentation::RUNTIME_CONNECTION_LOST,
            id,
            None,
            None,
            if scheduled_recovery {
                "recovering"
            } else {
                "failed"
            },
            Self::exit_reason_label(Some(exit_reason)),
            "lost",
            (attempts > 0).then_some(attempts),
        );
        if exhausted {
            self.emit_runtime_lifecycle(
                &crate::instrumentation::RUNTIME_RECOVERY_FAILED,
                id,
                None,
                None,
                "failed",
                Self::exit_reason_label(Some(exit_reason)),
                "failed",
                Some(attempts),
            );
        }
        if scheduled_recovery {
            if let Some(attempt) = self
                .sessions
                .get_mut(id)
                .and_then(|owned| owned.start_attempt.as_mut())
            {
                attempt.worker_token = None;
            }
            return;
        }
        self.revoke_reserved_prompt(id);
        if let Some(owned) = self.sessions.get_mut(id) {
            if let Some(attempt) = &mut owned.start_attempt
                && attempt.terminal.is_none()
            {
                attempt.terminal = Some(Err(StartAttemptFailure::Failed(message.clone())));
            }
            if let Some(pending) = &owned.host.pending_prompt {
                owned.prompt_failure = Some((
                    pending.version,
                    PromptFailure::Feedback(ExecutionFeedback::StartFailed(message)),
                ));
            }
            owned.host.pending_prompt = None;
            owned.host.pending_settings = None;
            owned.host.pending_settings_deadline = None;
            owned.startup_selection = None;
            if let Some((_, gate)) = owned.queue_dispatch_gate.take() {
                gate.set_authority(None, false);
            }
        }
    }

    fn explicit_resume_allowed(&self, id: &SessionId) -> bool {
        let Some(owned) = self.sessions.get(id) else {
            return false;
        };
        if let Some(negotiated) = owned.negotiated_recovery {
            return negotiated.supports_exact_recovery();
        }
        if owned.last_exit_reason.is_some_and(|reason| {
            !matches!(
                reason,
                octarium_agent_protocol::ExitReason::StartupFailed
                    | octarium_agent_protocol::ExitReason::StartupTimeout
            )
        }) && let Some(profile) = self.session_profile(id)
        {
            return profile.recovery_support().supports_exact_recovery();
        }
        true
    }

    /// Drives scheduled automatic recovery attempts bounded by [`super::MAX_RECOVERY_ATTEMPTS`].
    pub fn tick_recoveries(
        &mut self,
        now: Instant,
        mut allow_selection: impl FnMut(&SessionId) -> Option<RecordedSelection>,
    ) {
        if self.retiring {
            return;
        }
        let due: Vec<_> = self
            .sessions
            .iter()
            .filter_map(|(id, owned)| {
                (owned.close_open
                    && owned.generation.is_none()
                    && owned.host.start_token.is_none()
                    && !owned.recovery_exhausted
                    && !self.retiring_starts.contains_key(id)
                    && owned.recovery_next_at.is_some_and(|due| now >= due))
                .then_some(id.clone())
            })
            .collect();
        for id in due {
            let Some(selection) = allow_selection(&id) else {
                self.cancel_recovery(&id);
                continue;
            };
            let Some(owned) = self.sessions.get_mut(&id) else {
                continue;
            };
            if owned.recovery_attempts >= super::MAX_RECOVERY_ATTEMPTS {
                owned.recovery_exhausted = true;
                owned.recovery_next_at = None;
                owned.had_work_at_exit = false;
                continue;
            }
            owned.recovery_attempts += 1;
            owned.recovery_next_at = None;
            if let Err(error) = self.ensure_runtime(&id, selection)
                && matches!(
                    error,
                    ExecutionFeedback::NotOpen
                        | ExecutionFeedback::Stopping
                        | ExecutionFeedback::Unsupported { .. }
                )
            {
                self.cancel_recovery(&id);
            }
        }
    }

    /// Last refusal recorded for this session, cleared by a successful send.
    pub fn last_feedback(&self, id: &SessionId) -> Option<&ExecutionFeedback> {
        self.sessions.get(id)?.host.last_feedback.as_ref()
    }

    /// Actual outstanding reservation; a retry without a worker is not a token.
    pub fn start_reservation(&self, id: &SessionId) -> Option<u64> {
        self.sessions.get(id)?.host.start_token
    }

    pub fn start_attempt(&self, id: &SessionId) -> Option<&StartAttemptObservation> {
        self.sessions.get(id)?.start_attempt.as_ref()
    }

    /// Read-only admission revalidation for an observer of startup ownership.
    /// Does not capture selection, retry, flush a prompt, or access the driver.
    pub fn runtime_intent_guard(&self, id: &SessionId) -> Result<(), ExecutionFeedback> {
        if self.retiring {
            return Err(ExecutionFeedback::Stopping);
        }
        if self.release_in_flight(id) {
            return Err(ExecutionFeedback::Stopping);
        }
        if self.queue_control_pending(id) {
            return Err(ExecutionFeedback::Busy);
        }
        let owned = self.sessions.get(id).ok_or(ExecutionFeedback::NotOpen)?;
        let matching_terminal_failure = owned.start_attempt.as_ref().is_some_and(|attempt| {
            matches!(attempt.terminal, Some(Err(StartAttemptFailure::Failed(_))))
                && attempt.worker_token.is_some_and(|token| {
                    self.retiring_starts.get(id) == Some(&RetiringStart::Pending(token))
                })
        });
        if !owned.close_open
            || owned.host.quarantined.is_some()
            || (self.retiring_starts.contains_key(id) && !matching_terminal_failure)
        {
            return Err(ExecutionFeedback::Stopping);
        }
        if owned
            .host
            .pending_prompt
            .as_ref()
            .is_some_and(|p| owned.prompt_ready != Some(p.version))
        {
            return Err(ExecutionFeedback::Starting);
        }
        Ok(())
    }

    /// Expires stalled starts, then retries unsent user intents that were not
    /// accepted. Bounded by [`MAX_START_RETRIES`]; opening reads defer retries.
    pub fn tick_startups(&mut self, now: Instant) {
        self.tick_startups_inner(now);
        self.log_lifecycle();
    }

    fn tick_startups_inner(&mut self, now: Instant) {
        let expired: Vec<_> = self
            .sessions
            .iter()
            .filter_map(|(id, owned)| {
                owned
                    .host
                    .start_deadline
                    .is_some_and(|deadline| now >= deadline)
                    .then_some(id.clone())
            })
            .collect();
        for id in expired {
            let Some(owned) = self.sessions.get_mut(&id) else {
                continue;
            };
            let token = owned.host.start_token.take().expect("deadline has token");
            let attached = owned.generation.is_some();
            owned.host.start_deadline = None;
            owned.host.start_retry = None;
            if attached {
                // The already-running attachment is authoritative.
                continue;
            }
            // These intents were never accepted. Do not automatically replay.
            if let Some(pending) = &owned.host.pending_prompt {
                owned.prompt_failure = Some((pending.version, PromptFailure::DeadlineExceeded));
            }
            owned.host.pending_prompt = None;
            owned.host.pending_settings = None;
            owned.host.pending_settings_deadline = None;
            self.retiring_starts
                .insert(id.clone(), RetiringStart::Pending(token));
            if let Some(attempt) = self
                .sessions
                .get_mut(&id)
                .and_then(|owned| owned.start_attempt.as_mut())
            {
                attempt.reason = "deadline_exceeded";
            }
            if let Some(owned) = self.sessions.get_mut(&id) {
                owned.pending_exit_reason =
                    Some(octarium_agent_protocol::ExitReason::StartupTimeout);
            }
            self.fail_start(&id, "Agent session startup timed out".to_owned());
        }
        let ids: Vec<_> = self.sessions.keys().cloned().collect();
        for id in ids {
            let Some(owned) = self.sessions.get(&id) else {
                continue;
            };
            if !owned.close_open {
                continue;
            }
            if let Some(attempts) = self
                .sessions
                .get(&id)
                .and_then(|owned| owned.host.start_retry)
            {
                if attempts >= MAX_START_RETRIES {
                    self.sessions
                        .get_mut(&id)
                        .expect("session open")
                        .host
                        .start_retry = None;
                    self.fail_start(&id, "Agent session startup remained busy".into());
                } else {
                    let selection = self.sessions[&id]
                        .startup_selection
                        .clone()
                        .expect("retry retains selected startup");
                    match self.ensure_runtime(&id, selection) {
                        Ok(_) => {
                            self.sessions
                                .get_mut(&id)
                                .expect("session open")
                                .host
                                .start_retry = None;
                        }
                        Err(ExecutionFeedback::Busy) => {
                            self.sessions
                                .get_mut(&id)
                                .expect("session open")
                                .host
                                .start_retry = Some(attempts + 1);
                        }
                        Err(error) => {
                            self.fail_start(&id, format!("{error:?}"));
                        }
                    }
                }
            }
            self.flush_deferred_prompt(&id);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_start_retry(&self, id: &SessionId) -> Option<u8> {
        self.sessions.get(id)?.host.start_retry
    }
}
