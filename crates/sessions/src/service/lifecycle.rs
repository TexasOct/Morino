//! Session ownership lifecycle: open/close, native identity, retirement and quarantine.

use std::{path::Path, sync::atomic::Ordering};

use octarium_api::{BackendError, ErrorCode, identity::WorkspaceKey};

use super::{OwnedSession, RetiringStart, RuntimeAdapter, RuntimeService, producer_lock_error};
use crate::{
    domain::{SessionId, SessionSummary},
    runtime::host::SessionRuntimeHost,
};

impl<A: RuntimeAdapter + 'static> RuntimeService<A> {
    pub fn begin_retirement(&mut self) {
        let transitioned = !self.retiring;
        self.retiring = true;
        for job in self.dispatch_jobs.values() {
            let _ = job.owner.revoke();
        }
        for owned in self.sessions.values_mut() {
            owned.recovery_next_at = None;
            owned.had_work_at_exit = false;
            if owned.generation.is_some() {
                owned.pending_exit_reason =
                    Some(octarium_agent_protocol::ExitReason::DaemonShutdown);
            }
            if let Some((_, gate)) = &owned.queue_dispatch_gate {
                gate.set_authority(None, false);
            }
        }
        if transitioned {
            self.mark_bounded_poll_ready();
        }
    }

    pub fn retirement_started(&self) -> bool {
        self.retiring
    }

    /// Hidden failed-start custody survives session removal and empty output.
    /// Contention keeps cleanup eligible; the service pump never waits here.
    pub(super) fn runtime_cleanup_pending(&self) -> bool {
        self.runtime
            .try_lock()
            .map_or(true, |runtime| runtime.has_pending_cleanup())
    }

    pub fn retirement_ready(&self) -> Result<bool, BackendError> {
        let producers = self.producers.try_lock().map_err(producer_lock_error)?;
        if !producers.running.is_empty() {
            return Ok(false);
        }
        if self.runtime.is_poisoned() || self.event_wake_exhausted.load(Ordering::SeqCst) {
            return Err(BackendError::new(
                ErrorCode::WorkerFailed,
                "runtime wake or supervisor accounting failed",
            ));
        }
        if producers.broken {
            return Err(BackendError::new(
                ErrorCode::WorkerFailed,
                "runtime producer accounting failed",
            ));
        }
        if !producers.unclaimed.is_empty()
            || self.bounded_drain_gate()
            || !self.queue_physical.is_empty()
            || !self.dispatch_jobs.is_empty()
            || self.poll_in_flight
            || self.event_wake_epoch.load(Ordering::SeqCst) != self.drained_event_epoch
            || !self.poll_batch.is_empty()
            || !self.events.is_empty()
            || !self.deferred_starts.is_empty()
            || !self.deferred_stops.is_empty()
            || !self.retiring_starts.is_empty()
            || self.stops.values().any(|stop| stop.result.is_none())
        {
            return Ok(false);
        }
        drop(producers);
        if self.runtime_cleanup_pending() {
            return Ok(false);
        }
        Ok(self.sessions.values().all(|owned| {
            owned.host.start_token.is_none()
                && owned.host.start_retry.is_none()
                && owned.host.pending_prompt.is_none()
                && owned.host.pending_settings.is_none()
                && owned.host.pending.is_empty()
                && owned.host.queue_control_deadline.is_none()
        }))
    }

    /// Retains a session identity for execution without starting an agent. Reopening
    /// an identity keeps its prior execution state.
    pub fn open(
        &mut self,
        workspace: WorkspaceKey,
        summary: SessionSummary,
    ) -> Result<(), BackendError> {
        let native = if let Some(native) = self.agent_catalog.confirmed_identity(&summary.id) {
            Some(native.locator)
        } else {
            match summary.session_file.as_ref() {
                Some(path) => Some(
                    self.session_catalog(&summary.id)
                        .map_err(|error| {
                            BackendError::new(ErrorCode::Unsupported, error.to_string())
                        })?
                        .native_ref(&summary.workspace_root, path)
                        .ok_or_else(|| {
                            BackendError::new(
                                ErrorCode::Unsupported,
                                "saved file locator is unsupported by this agent",
                            )
                        })?,
                ),
                None => None,
            }
        };
        self.open_with_native(workspace, summary, native);
        Ok(())
    }

    pub fn open_with_native(
        &mut self,
        workspace: WorkspaceKey,
        summary: SessionSummary,
        native: Option<octarium_agent_protocol::NativeSessionRef>,
    ) {
        self.open_owned(workspace, summary, native, None);
    }

    /// Retain a new owner without consulting any saved/native source. Its exact
    /// epoch and argv remain pinned until the original worker result attaches.
    pub fn open_fresh(
        &mut self,
        workspace: WorkspaceKey,
        summary: SessionSummary,
        epoch: u64,
        selection: octarium_agent_protocol::RecordedSelection,
    ) -> Result<(), BackendError> {
        if epoch == 0 || self.sessions.contains_key(&summary.id) {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "fresh runtime owner is unavailable",
            ));
        }
        let (profile, catalog) = self.fresh_registration("pi")?;
        if profile.identity().key.as_str() != "pi"
            || profile.settings_discovery() != octarium_agent_protocol::SettingsDiscovery::Offline
        {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "fresh startup requires Pi offline settings",
            ));
        }
        self.open_owned(
            workspace,
            summary,
            None,
            Some(super::FreshStart {
                epoch,
                selection,
                profile,
                catalog,
            }),
        );
        Ok(())
    }

    fn open_owned(
        &mut self,
        workspace: WorkspaceKey,
        summary: SessionSummary,
        native: Option<octarium_agent_protocol::NativeSessionRef>,
        fresh_start: Option<super::FreshStart>,
    ) {
        let id = summary.id.clone();
        self.revoke_reserved_prompt(&id);
        if self
            .sessions
            .get(&id)
            .is_some_and(|owned| !owned.close_open)
        {
            self.detach_owned_queue(&id, None);
            self.sessions.remove(&id);
        }
        let native_identity = fresh_start
            .is_none()
            .then(|| self.agent_catalog.confirmed_identity(&id))
            .flatten();
        let native = native_identity
            .as_ref()
            .map(|identity| identity.locator.clone())
            .or(native);
        self.sessions.entry(id).or_insert_with(|| OwnedSession {
            host: SessionRuntimeHost::default(),
            prompt_ready: None,
            prompt_input: None,
            prompt_settings_ready: None,
            dispatch_settings: None,
            queue_dispatch_gate: None,
            startup_selection: None,
            fresh_start,
            delivered_prompt_lease: None,
            prompt_failure: None,
            start_attempt: None,
            workspace,
            generation: None,
            workspace_root: summary.workspace_root.clone(),
            native,
            native_identity,
            has_active_work: false,
            close_open: true,
            last_exit_reason: None,
            pending_exit_reason: None,
            negotiated_recovery: None,
            recovery_attempts: 0,
            recovery_exhausted: false,
            recovery_next_at: None,
            had_work_at_exit: false,
            attached_at: None,
        });
    }

    /// True until this owner's exact fresh launch result has attached.
    pub fn fresh_start_pending(&self, id: &SessionId) -> bool {
        self.sessions
            .get(id)
            .is_some_and(|owned| owned.fresh_start.is_some())
    }

    /// Adopt an adapter-confirmed locator only for the current live owner.
    /// A later settings read cannot silently replace an existing native source.
    pub fn refresh_native_identity(&mut self, id: &SessionId) -> Option<SessionId> {
        if self.sessions.get(id)?.fresh_start.is_some() {
            return None;
        }
        let identity = self.agent_catalog.confirmed_identity(id)?;
        if self
            .sessions
            .get(id)
            .is_some_and(|owned| owned.native_identity.as_ref() != Some(&identity))
        {
            self.revoke_reserved_prompt(id);
        }
        let owned = self.sessions.get_mut(id)?;
        owned.native = Some(identity.locator.clone());
        owned.native_identity = Some(identity.clone());
        Some(identity.session_id)
    }

    pub fn native_session_id(&self, id: &SessionId) -> Option<&SessionId> {
        self.sessions
            .get(id)?
            .native_identity
            .as_ref()
            .map(|native| &native.session_id)
    }

    pub fn confirm_native_source(
        &mut self,
        id: &SessionId,
        generation: u64,
        path: &Path,
    ) -> Result<(), String> {
        self.confirm_native_source_continuity(id, generation, path, None)
            .map(|_| ())
    }

    /// Confirms an adapter-reported locator against the retained native source
    /// and reports whether it continues the previously projected file.
    ///
    /// The result is `true` only for an existing file locator whose previously
    /// projected file was absent or resolves to that bound file. A first-ever
    /// runtime locator binding and an existing non-file locator still succeed
    /// but return `false`; failures keep their existing text and behavior.
    pub fn confirm_native_source_continuity(
        &mut self,
        id: &SessionId,
        generation: u64,
        path: &Path,
        projected_file: Option<&Path>,
    ) -> Result<bool, String> {
        let catalog = self
            .session_catalog(id)
            .map_err(|error| error.to_string())?;
        let owned = self.sessions.get_mut(id).ok_or("session is not retained")?;
        if !owned.close_open
            || owned.generation != Some(generation)
            || owned.host.quarantined == Some(generation)
        {
            return Err("native source confirmation is stale".into());
        }
        let native = catalog
            .native_ref(&owned.workspace_root, path)
            .ok_or("adapter cannot interpret the confirmed native locator")?;
        let Some(current) = &owned.native else {
            owned.native = Some(native);
            return Ok(false);
        };
        if current != &native && !same_file(current.as_file(), native.as_file()) {
            return Err("adapter changed the retained native session source".into());
        }
        let Some(bound) = current.as_file() else {
            return Ok(false);
        };
        Ok(match projected_file {
            None => true,
            Some(projected) => same_file(Some(projected), Some(bound)),
        })
    }

    /// Invalidates event delivery for this generation until its stop ack or
    /// exit, matching the shipped identity-mismatch quarantine.
    pub fn quarantine(&mut self, id: &SessionId, generation: u64) {
        if self.generation(id) == Some(generation) {
            self.revoke_queue_dispatch(id);
        }
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.host.quarantine(generation);
        }
    }

    /// Marks a session closed and schedules the exact-generation stop. The
    /// identity stays reserved until the matching generation is reaped, so a
    /// new tab cannot adopt a process started for the removed resource.
    pub fn close_session(&mut self, id: &SessionId, generation: Option<u64>) {
        self.revoke_queue_dispatch(id);
        self.detach_owned_queue(id, generation);
        let Some(owned) = self.sessions.get_mut(id) else {
            return;
        };
        owned.close_open = false;
        owned.recovery_next_at = None;
        owned.had_work_at_exit = false;
        owned.pending_exit_reason = Some(octarium_agent_protocol::ExitReason::SessionClosed);
        if let Some(token) = owned.host.start_token {
            // A start is still in flight; retain the reservation keyed by token
            // until its outcome is known.
            self.retiring_starts
                .insert(id.clone(), RetiringStart::Pending(token));
        }
        match generation {
            Some(generation) => {
                self.retiring_starts
                    .insert(id.clone(), RetiringStart::Stopping(generation));
                self.stop_generation(id.clone(), generation);
            }
            None => {
                // No live process owns the remaining work: release the tab.
                if !self.retiring_starts.contains_key(id) && !self.queue_control_pending(id) {
                    self.sessions.remove(id);
                }
            }
        }
    }
}

/// Exact or canonical equality of two native file locators. A missing locator
/// never matches, so a source without a file has no file continuity.
fn same_file(left: Option<&Path>, right: Option<&Path>) -> bool {
    let (Some(left), Some(right)) = (left, right) else {
        return false;
    };
    left == right
        || matches!(
            (left.canonicalize(), right.canonicalize()),
            (Ok(left), Ok(right)) if left == right
        )
}
