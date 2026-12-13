//! One Reserve over the admitted control lane; durable Inspect never replays it.
use octarium_api::{BackendError, ServiceId, workspace::drafts::WorkspaceDraftIntent};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use octarium_protocol::RequestId;
use octarium_ui_workspace::provisioning::{
    Prepared, ReceiptError, ReservationOriginal, Reserve, inspect_reservation,
};
use octarium_ui_workspace::provisioning::{WorkspaceProvisioningOutcome, WorkspaceReservation};
use octarium_wire::workspace::provisioning::{
    FEATURE_WORKSPACE_PROVISIONING_RESERVE, FEATURE_WORKSPACE_PROVISIONING_WORKTREE,
    WireWorkspaceProvisioningReply, WireWorkspaceReservationOriginal,
};

use super::RemoteError;
use crate::ClientControl;

mod execution;
pub use execution::{PreparedWorkspaceExecution, WorkspaceExecutionOriginal};

#[cfg(test)]
mod tests;

fn receipt_error(error: RemoteError) -> ReceiptError {
    match error {
        RemoteError::Operation(error) => ReceiptError::Operation(error),
        error => ReceiptError::Unavailable(error.to_string()),
    }
}

/// Immutable captured proposal for original-only observation.
#[derive(Clone, Debug)]
pub struct WorkspaceReservationOriginal(ReservationOriginal);
impl WorkspaceReservationOriginal {
    pub fn new(
        intent: WorkspaceDraftIntent,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<Self, BackendError> {
        ReservationOriginal::new(intent, workspace, session).map(Self)
    }

    pub fn intent(&self) -> &WorkspaceDraftIntent {
        self.0.intent()
    }

    pub fn workspace(&self) -> &WorkspaceId {
        self.0.workspace()
    }

    pub fn session(&self) -> &SessionId {
        self.0.session()
    }

    pub fn backend(&self) -> &octarium_api::BackendId {
        self.0.backend()
    }

    /// Durable observation; never mutates, allocates, acquires or executes.
    pub fn inspect(
        &self,
        control: &ClientControl,
        expected: &ServiceId,
    ) -> WorkspaceProvisioningOutcome {
        let result = (|| {
            if expected.backend != *self.backend() {
                return Err(RemoteError::Closed(
                    "the provisioning original belongs to another backend".into(),
                ));
            }
            let lane = control.control_client()?;
            if expected.epoch == 0
                || lane.server().backend_id != expected.backend.as_str()
                || lane.server().epoch.0 != expected.epoch
            {
                return Err(RemoteError::Closed(
                    "the captured provisioning service is unavailable".into(),
                ));
            }
            inspect_reservation(
                &lane.requests,
                expected,
                self.intent().operation.as_str().to_owned(),
            )
            .map_err(RemoteError::from)
        })();
        self.observe_reply(result, false)
    }

    fn observe_reply(
        &self,
        result: Result<WireWorkspaceProvisioningReply, RemoteError>,
        executed: bool,
    ) -> WorkspaceProvisioningOutcome {
        self.0
            .observe_reply(result.map_err(receipt_error), executed)
    }
}

impl ClientControl {
    pub fn supports_workspace_provisioning_reserve(&self) -> bool {
        self.bootstrap()
            .capabilities
            .features
            .iter()
            .any(|feature| feature == FEATURE_WORKSPACE_PROVISIONING_RESERVE)
    }

    /// Freeze a proposal and its full expected service without sending. Retain
    /// `original()` before Execute/Reserve; uncertain IO is never retried here.
    pub fn prepare_workspace_reservation(
        &self,
        expected: &ServiceId,
        intent: WorkspaceDraftIntent,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<PreparedWorkspaceReservation, RemoteError> {
        if !self.supports_workspace_provisioning_reserve() {
            return Err(RemoteError::Unsupported(
                "this daemon does not advertise durable workspace provisioning".into(),
            ));
        }
        if intent.target.worktree_base.is_some()
            && !self
                .bootstrap()
                .capabilities
                .features
                .iter()
                .any(|feature| feature == FEATURE_WORKSPACE_PROVISIONING_WORKTREE)
        {
            return Err(RemoteError::Unsupported(
                "this daemon cannot reserve an isolated worktree".into(),
            ));
        }
        if intent.target.backend != expected.backend {
            return Err(RemoteError::Closed(
                "the provisioning target belongs to another backend".into(),
            ));
        }
        let original = WorkspaceReservationOriginal::new(intent, workspace, session)
            .map_err(RemoteError::Operation)?;
        let request = Reserve::new(
            expected,
            WireWorkspaceReservationOriginal {
                intent: original.intent().into(),
                workspace: original.workspace().as_str().to_owned(),
                session: original.session().0.clone(),
            },
        )?;
        let lane = self.control_client()?;
        if lane.server().backend_id != expected.backend.as_str()
            || lane.server().epoch.0 != expected.epoch
        {
            return Err(RemoteError::Closed(
                "the captured provisioning authority was replaced; reopen the reservation".into(),
            ));
        }
        let request = request.bind(lane.requests.clone())?;
        Ok(PreparedWorkspaceReservation { original, request })
    }
}

/// Intentionally not Clone. There is no replay/reconnect Reserve method.
pub struct PreparedWorkspaceReservation {
    original: WorkspaceReservationOriginal,
    request: Prepared<WireWorkspaceProvisioningReply>,
}
impl PreparedWorkspaceReservation {
    pub fn id(&self) -> &RequestId {
        self.request.id()
    }
    pub fn original(&self) -> WorkspaceReservationOriginal {
        self.original.clone()
    }
    pub fn execute(self) -> WorkspaceProvisioningOutcome {
        let result = self.request.send().map_err(RemoteError::from);
        self.original.observe_reply(result, true)
    }
}
