//! Command and settings admission against an attached generation.

use std::{
    sync::TryLockError,
    time::{Duration, Instant},
};

use octarium_agent_protocol::{HistoryAnchor, SessionIntent};
use octarium_domain::SessionId;
use octarium_telemetry::CANCEL_REQUESTED;

use super::{
    AgentRuntimeHost, CommandAttemptError, ExecutionFeedback, PendingCommand, RuntimeService,
};

impl<A: AgentRuntimeHost + 'static> RuntimeService<A> {
    pub fn correlate(&mut self, id: &SessionId, request_id: &str) -> Option<PendingCommand> {
        self.sessions
            .get_mut(id)
            .and_then(|owned| owned.host.correlate(request_id))
    }

    pub fn set_settings_context(&mut self, id: &SessionId, context: u64) {
        if self
            .sessions
            .get(id)
            .is_some_and(|owned| owned.host.settings_context != context)
        {
            self.revoke_reserved_prompt(id);
            if let Some(owned) = self.sessions.get_mut(id) {
                owned.dispatch_settings = None;
            }
        }
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.host.settings_context = context;
        }
    }

    pub fn history_pending(&self, id: &SessionId) -> bool {
        self.sessions.get(id).is_some_and(|owned| {
            owned
                .host
                .pending
                .values()
                .any(|receipt| receipt.kind == "get_entries")
        })
    }

    pub fn pending_settings_read(&self, id: &SessionId, context: u64) -> Option<String> {
        self.sessions
            .get(id)?
            .host
            .pending
            .iter()
            .find(|(_, receipt)| receipt.kind == "get_state" && receipt.context == context)
            .map(|(request, _)| request.clone())
    }

    pub fn has_settings_read(&self, id: &SessionId, request: &str, context: u64) -> bool {
        self.sessions
            .get(id)
            .and_then(|owned| owned.host.pending.get(request))
            .is_some_and(|receipt| receipt.kind == "get_state" && receipt.context == context)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_pending_command(&self, id: &SessionId, request: &str) -> Option<&PendingCommand> {
        self.sessions
            .get(id)
            .and_then(|owned| owned.host.pending.get(request))
    }

    /// Records a transport-accepted command against this identity.
    pub fn accept_command(
        &mut self,
        id: &SessionId,
        request_id: String,
        kind: String,
        cursor: bool,
    ) {
        if let Some(owned) = self.sessions.get_mut(id) {
            owned.host.accepted(request_id, kind, cursor);
        }
    }

    /// Delivers one command through the bounded runtime seam and registers its
    /// receipt only after the runtime accepted it.
    ///
    /// A full or disconnected command queue is a typed refusal with no pending
    /// entry and no effect on any draft; the caller may defer and retry. This is
    /// the local queue-admission/uncertain-outcome seam: acceptance means the
    /// command reached the agent, not that the agent settled.
    pub fn send_command(
        &mut self,
        id: &SessionId,
        command: SessionIntent,
    ) -> Result<String, ExecutionFeedback> {
        self.try_send_command(id, command)
            .map_err(|error| match error {
                CommandAttemptError::MutexWouldBlock => ExecutionFeedback::Busy,
                CommandAttemptError::Refused(error) => error,
            })
    }

    /// Admits one fenced settings setter across a short runtime-lock turn.
    ///
    /// The retry is strictly before runtime effect: [`Self::try_send_command`]
    /// either registers the original receipt or reports that the internal lock
    /// was busy. Agent refusals are never replayed. A longer availability
    /// failure still returns the typed busy refusal.
    pub fn send_settings_setter(
        &mut self,
        id: &SessionId,
        command: SessionIntent,
    ) -> Result<String, ExecutionFeedback> {
        let until = Instant::now() + Duration::from_millis(250);
        loop {
            match self.try_send_command(id, command.clone()) {
                Ok(receipt) => return Ok(receipt),
                Err(CommandAttemptError::MutexWouldBlock) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(CommandAttemptError::MutexWouldBlock) => return Err(ExecutionFeedback::Busy),
                Err(CommandAttemptError::Refused(error)) => return Err(error),
            }
        }
    }

    /// Distinguish internal lock contention before any command effect from an
    /// agent refusal. Only the former authorizes a retained unsent read retry.
    pub fn try_send_command(
        &mut self,
        id: &SessionId,
        command: SessionIntent,
    ) -> Result<String, CommandAttemptError> {
        if self.release_in_flight(id) {
            return Err(ExecutionFeedback::Stopping.into());
        }
        let kind = command.name().to_owned();
        // Every competing command invalidates the unsent original before it
        // can contend for the runtime. A later successful read cannot rearm it.
        self.revoke_reserved_prompt(id);
        if self.queue_control_pending(id)
            && !matches!(
                kind.as_str(),
                "get_state"
                    | "get_entries"
                    | "get_available_models"
                    | "get_available_thinking_levels"
            )
        {
            return Err(ExecutionFeedback::Busy.into());
        }
        let cursor = matches!(
            &command,
            SessionIntent::ReadHistory {
                anchor: HistoryAnchor::After(_)
            }
        );
        if !self.sessions.contains_key(id) {
            return Err(ExecutionFeedback::NotOpen.into());
        }
        self.validate_intent(id, &command)
            .map_err(ExecutionFeedback::from)?;
        let mut command = command;
        if let SessionIntent::Prompt { text, .. } = &mut command {
            *text = text.trim().to_owned();
        }
        let result = match self.runtime.try_lock() {
            Ok(mut runtime) => runtime
                .send(id, command)
                .map(|receipt| receipt.0)
                .map_err(Into::into),
            Err(TryLockError::WouldBlock) => return Err(CommandAttemptError::MutexWouldBlock),
            Err(TryLockError::Poisoned(_)) => Err(ExecutionFeedback::Disconnected),
        };
        let Some(owned) = self.sessions.get_mut(id) else {
            return Err(ExecutionFeedback::NotOpen.into());
        };
        match result {
            Ok(request_id) => {
                if kind == "abort"
                    && let Some(logger) = &self.logger
                {
                    logger.emit(
                        &CANCEL_REQUESTED,
                        &octarium_telemetry::service_context(
                            logger,
                            &self.service,
                            Some(&owned.workspace),
                            Some(&id.0),
                        ),
                        |f| {
                            f.label("origin", "explicit");
                        },
                    );
                }
                owned.host.accepted(request_id.clone(), kind, cursor);
                Ok(request_id)
            }
            Err(error) => {
                owned.host.last_feedback = Some(error.clone());
                Err(error.into())
            }
        }
    }
}
