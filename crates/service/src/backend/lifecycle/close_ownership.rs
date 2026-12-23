//! Connection custody for uncommitted session closes, independent of observers.
use std::time::{Duration, Instant};

use octarium_agent_protocol::AgentRuntimeHost;
use octarium_api::{
    BackendError, Command, CommandResult, ErrorCode, PermissionDecisionOwner, QueueRecoveryOwner,
    SessionCloseOwner,
};

use crate::backend::{
    CommandRequest, LocalBackend, LocalBackendWorker, queue::completion::CommandCompletion,
};

pub(in crate::backend) const SESSION_CLOSE_PREPARATION_TTL: Duration = Duration::from_secs(60);

pub(in crate::backend) fn revoked() -> BackendError {
    BackendError::new(
        ErrorCode::Cancelled,
        "session-close connection was released",
    )
}

pub(in crate::backend) fn is_session_close(command: &Command) -> bool {
    matches!(
        command,
        Command::PrepareSessionClose { .. }
            | Command::PrepareSessionCloseAt { .. }
            | Command::PrepareSessionCloseAtBy { .. }
            | Command::CommitSessionClose { .. }
            | Command::CancelSessionClose { .. }
    )
}

impl LocalBackend {
    pub(in crate::backend) fn admit_owned_command(
        &self,
        command: Command,
        owner: Option<SessionCloseOwner>,
        permission_owner: Option<PermissionDecisionOwner>,
        recovery_owner: Option<QueueRecoveryOwner>,
    ) -> Result<CommandRequest, BackendError> {
        let admission = self
            .inner
            .admission
            .try_lock()
            .map_err(super::retirement::lock_error)?;
        admission.require_active()?;
        let mut completions = self
            .inner
            .command_completions
            .try_lock()
            .map_err(super::retirement::lock_error)?;
        let quiet = matches!(
            &command,
            Command::Settings {
                intent: octarium_api::commands::SettingsIntent::Refresh
                    | octarium_api::commands::SettingsIntent::Retry,
                ..
            } | Command::RefreshSubagentObservation { .. }
        );
        // Capture response authority before publication, not when the worker
        // eventually drains the command after a later responder has arrived.
        let permission_epoch = if matches!(&command, Command::DecidePermission { .. }) {
            Some(
                self.inner
                    .permission_consumer
                    .current()
                    .ok_or_else(crate::backend::session::withdrawn)?,
            )
        } else {
            None
        };
        let operation = octarium_telemetry::operation(&command);
        let (handle, completion) = self.inner.requests.admit(command)?;
        let completion = CommandCompletion::new(completion, &self.inner.command_started, quiet)
            .with_operation(operation)
            .with_close_owner(owner)
            .with_permission_epoch(permission_epoch)
            .with_permission_owner(permission_owner)
            .with_recovery_owner(recovery_owner);
        completions.insert(handle.id().clone(), completion);
        Ok(handle)
    }
}

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn validate_close_owner(
        &self,
        command: &Command,
        completion: &CommandCompletion,
    ) -> Result<(), BackendError> {
        if completion
            .close_owner()
            .is_some_and(SessionCloseOwner::is_revoked)
        {
            return Err(revoked());
        }
        let token = match command {
            Command::CommitSessionClose { token } | Command::CancelSessionClose { token } => token,
            _ => return Ok(()),
        };
        let owner = self
            .state
            .lifecycle
            .session_closes
            .get(&token.sequence)
            .filter(|entry| &entry.token == token)
            .map(|entry| &entry.owner)
            .or_else(|| self.state.lifecycle.releases.close_owner(token));
        if let Some(owner) = owner {
            let matches = match (owner.as_ref(), completion.close_owner()) {
                (None, None) => true,
                (Some(owner), Some(caller)) => owner.same_owner(caller),
                _ => false,
            };
            if !matches {
                return Err(BackendError::new(
                    ErrorCode::Rejected,
                    "session close belongs to another connection",
                ));
            }
        }
        Ok(())
    }

    pub(in crate::backend) fn retain_close_owner(
        &mut self,
        result: &Result<CommandResult, BackendError>,
        completion: &CommandCompletion,
    ) {
        if let Ok(CommandResult::SessionClosePrepared { token, .. }) = result
            && let Some(entry) = self.state.lifecycle.session_closes.get_mut(&token.sequence)
        {
            entry.owner = completion.close_owner().cloned();
        }
    }

    /// Worker-owned cleanup: no queue capacity, returned receipt or UI retry needed.
    pub(in crate::backend) fn abandon_session_closes(&mut self) -> usize {
        let now = Instant::now();
        let tokens: Vec<_> = self
            .state
            .lifecycle
            .session_closes
            .values()
            .filter(|entry| {
                entry
                    .owner
                    .as_ref()
                    .is_some_and(SessionCloseOwner::is_revoked)
                    || now.saturating_duration_since(entry.created_at)
                        >= SESSION_CLOSE_PREPARATION_TTL
            })
            .map(|entry| entry.token.clone())
            .collect();
        for token in &tokens {
            // Exact token only; cancellation neither stops execution nor removes a session.
            let _ = self.cancel_session_close(token.clone());
        }
        tokens.len()
    }
}
