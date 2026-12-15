//! Forward a consuming original only through its already-retained workspace.

use octarium_api::{BackendError, ErrorCode, ServiceId, identity::RuntimeLease};
use octarium_store::workspaces::WorkspaceDispatchWinner;

use super::{LocalBackendOwner, SlotState, WorkspaceAcquireToken};

impl LocalBackendOwner {
    /// Forward one newly won dispatch to the exact already-attached service.
    ///
    /// This never acquires a workspace, opens/starts a session, arms a slot or
    /// retries. Every refusal consumes the winner without clearing its marker.
    /// The returned observer proves only the service's process-local native
    /// acknowledgement, not a durable handoff or permission to replay.
    pub fn dispatch_reserved_prompt(
        &self,
        token: &WorkspaceAcquireToken,
        lease: RuntimeLease,
        opening_incarnation: u64,
        winner: WorkspaceDispatchWinner,
    ) -> Result<octarium_service::ReservedPromptAcceptance, BackendError> {
        if winner.reservation().destination != lease.session {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "reserved dispatch destination does not match its runtime lease",
            ));
        }
        self.reserved_backend(token, &winner)?
            .dispatch_reserved_prompt(lease, opening_incarnation, winner)
    }

    /// Start only the existing reserved member through the service's fresh
    /// Pathless continuation. Workspace acquisition remains the caller's job;
    /// this never reconstructs a winner, retries, or opens a replacement slot.
    pub fn start_reserved_prompt(
        &self,
        token: &WorkspaceAcquireToken,
        expected_service: &ServiceId,
        winner: WorkspaceDispatchWinner,
    ) -> Result<octarium_service::ReservedPromptAcceptance, BackendError> {
        self.reserved_backend(token, &winner)?
            .start_reserved_prompt(expected_service, winner)
    }

    fn reserved_backend(
        &self,
        token: &WorkspaceAcquireToken,
        winner: &WorkspaceDispatchWinner,
    ) -> Result<&octarium_service::LocalBackend, BackendError> {
        self.admit(&token.workspace)?;
        if token.owner != self.owner || winner.generation() != self.generation() {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "reserved dispatch belongs to another owner or generation",
            ));
        }
        if winner.reservation().destination.workspace != token.workspace {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "reserved dispatch destination does not match its acquisition",
            ));
        }
        let slot = self.slots.get(&token.workspace).ok_or_else(|| {
            BackendError::new(ErrorCode::NotFound, "workspace acquisition is not retained")
        })?;
        if slot.token != *token {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "reserved workspace acquisition is no longer current",
            ));
        }
        if slot.retirement.is_some() {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "workspace is retiring",
            ));
        }
        let host = match &slot.state {
            SlotState::Ready(host) => host,
            SlotState::Failed(error) => return Err(error.clone()),
            SlotState::Retired => {
                return Err(BackendError::new(
                    ErrorCode::Closed,
                    "workspace host retired",
                ));
            }
            SlotState::Composing(_) => {
                return Err(BackendError::new(ErrorCode::Busy, "workspace is not ready"));
            }
        };
        if host.closed || host.retirement_deadline.is_some() || host.retirement_error.is_some() {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "workspace host is retiring",
            ));
        }
        if host.transition.is_some()
            || host.candidate_cleanup.is_some()
            || host.predecessor.is_some()
        {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "workspace host is transitioning",
            ));
        }
        if host.workspace.as_ref() != Some(&token.workspace) {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "workspace host scope changed",
            ));
        }
        host.backend
            .as_ref()
            .ok_or_else(|| BackendError::new(ErrorCode::Closed, "workspace host retired"))
    }
}
