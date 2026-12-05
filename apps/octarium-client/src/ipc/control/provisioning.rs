//! One Reserve over the admitted control lane; durable Inspect never replays it.
use octarium_api::{
    BackendError, ErrorCode, ServiceId, SessionKey,
    workspace::{
        drafts::{
            WorkspaceDraftIntent, WorkspaceDraftProposal, WorkspaceDraftProvisioningOriginal,
            WorkspaceDraftReservation, WorkspaceDraftSettings,
        },
        provisioning::{WorkspaceReservationRecord, WorkspaceReservationState},
    },
};
use octarium_client_workspace::provisioning::{Prepared, Reserve, inspect_reservation};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use octarium_protocol::RequestId;
use octarium_wire::workspace::provisioning::{
    FEATURE_WORKSPACE_PROVISIONING_RESERVE, WireWorkspaceProvisioningReply,
    WireWorkspaceReservationOriginal,
};

use super::RemoteError;
use crate::ClientControl;

mod execution;
pub use execution::{
    PreparedWorkspaceExecution, WorkspaceExecutionOriginal, WorkspaceExecutionOutcome,
    WorkspaceNativeAcceptance,
};

#[cfg(test)]
mod tests;

/// Replies deliberately omit the daemon-owned client namespace. Decoding uses a
/// local placeholder and drops it; correlation never compares or exposes it.
const OMITTED_CLIENT: &str = "wire-client-omitted";

#[derive(Debug)]
pub enum WorkspaceProvisioningOutcome {
    /// Durable registry membership facts only. Never an execution or Send claim.
    Reserved(Box<WorkspaceReservation>),
    Missing,
    Busy(String),
    Unknown(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceReservation {
    pub intent: WorkspaceDraftIntent,
    pub workspace: WorkspaceId,
    pub session: SessionId,
    pub state: WorkspaceReservationState,
    pub revision: u64,
    pub destination: SessionKey,
    pub membership_epoch: u64,
    pub effective_agent: String,
    pub effective_settings: WorkspaceDraftSettings,
}
impl WorkspaceReservation {
    /// Compact local custody only after comparing the complete captured original.
    /// Publicly constructed receipts must pass the same correlation boundary.
    pub fn draft_reservation(
        &self,
        original: &WorkspaceDraftProvisioningOriginal,
    ) -> Result<WorkspaceDraftReservation, BackendError> {
        original.validate()?;
        if self.intent != original.intent
            || self.workspace != original.workspace
            || self.session != original.session
        {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "reservation differs from the captured local provisioning original",
            ));
        }
        let reservation = WorkspaceDraftReservation {
            state: self.state,
            revision: self.revision,
            destination: self.destination.clone(),
            membership_epoch: self.membership_epoch,
            effective_agent: self.effective_agent.clone(),
            effective_settings: self.effective_settings.clone(),
        };
        reservation.validate_against(
            &original.intent,
            &WorkspaceDraftProposal {
                operation: original.intent.operation.clone(),
                workspace: original.workspace.clone(),
                session: original.session.clone(),
            },
        )?;
        Ok(reservation)
    }
}
impl From<WorkspaceReservationRecord> for WorkspaceReservation {
    fn from(value: WorkspaceReservationRecord) -> Self {
        Self {
            intent: value.original.intent,
            workspace: value.original.workspace,
            session: value.original.session,
            state: value.state,
            revision: value.revision,
            destination: value.destination,
            membership_epoch: value.membership_epoch,
            effective_agent: value.effective_agent,
            effective_settings: value.effective_settings,
        }
    }
}

/// Immutable captured proposal. Retain it before Reserve; Inspect addresses only
/// this operation and may outlive the original connection and epoch.
#[derive(Clone, Debug)]
pub struct WorkspaceReservationOriginal {
    original: WorkspaceDraftProvisioningOriginal,
}
impl WorkspaceReservationOriginal {
    pub fn new(
        intent: WorkspaceDraftIntent,
        workspace: WorkspaceId,
        session: SessionId,
    ) -> Result<Self, BackendError> {
        let original = WorkspaceDraftProvisioningOriginal {
            intent,
            workspace,
            session,
        };
        original.validate()?;
        Ok(Self { original })
    }
    pub fn intent(&self) -> &WorkspaceDraftIntent {
        &self.original.intent
    }
    pub fn workspace(&self) -> &WorkspaceId {
        &self.original.workspace
    }
    pub fn session(&self) -> &SessionId {
        &self.original.session
    }
    /// The target backend is captured with the original; a replacement control
    /// lane on the same backend may inspect it at a new epoch.
    pub fn backend(&self) -> &octarium_api::BackendId {
        &self.original.intent.target.backend
    }

    /// Durable observation; never mutates, allocates, acquires or executes.
    pub fn inspect(
        &self,
        control: &ClientControl,
        expected: &ServiceId,
    ) -> WorkspaceProvisioningOutcome {
        let result = (|| {
            if expected.backend != self.original.intent.target.backend {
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
                self.original.intent.operation.as_str().to_owned(),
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
        match result {
            Ok(reply) => {
                if let Err(error) = reply.validate() {
                    return WorkspaceProvisioningOutcome::Unknown(error.to_string());
                }
                if reply.operation != self.original.intent.operation.as_str() {
                    return WorkspaceProvisioningOutcome::Unknown(
                        "provisioning reply names another operation".into(),
                    );
                }
                match reply.record {
                    Some(record) => {
                        let client =
                            octarium_api::workspace::provisioning::WorkspaceProvisioningClient::parse(
                                OMITTED_CLIENT,
                            )
                            .expect("literal omitted client");
                        match record.to_api(client) {
                            Ok(record)
                                if record.original.intent == self.original.intent
                                    && record.original.workspace == self.original.workspace
                                    && record.original.session == self.original.session =>
                            {
                                WorkspaceProvisioningOutcome::Reserved(Box::new(record.into()))
                            }
                            _ => WorkspaceProvisioningOutcome::Unknown(
                                "provisioning receipt differs from the captured immutable original"
                                    .into(),
                            ),
                        }
                    }
                    None if !executed => WorkspaceProvisioningOutcome::Missing,
                    None => WorkspaceProvisioningOutcome::Unknown(
                        "reserve returned no durable receipt; inspect without replay".into(),
                    ),
                }
            }
            Err(RemoteError::Operation(error)) if error.code == ErrorCode::Busy => {
                WorkspaceProvisioningOutcome::Busy(error.detail)
            }
            Err(error) => WorkspaceProvisioningOutcome::Unknown(error.to_string()),
        }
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
