//! Correlation and settlement for the durable provisioning receipts.
#[cfg(test)]
mod tests;

use octarium_api::{
    BackendError, BackendId, ErrorCode, ServiceId, SessionKey,
    workspace::{
        drafts::{
            WorkspaceDraftExecution, WorkspaceDraftIntent, WorkspaceDraftProposal,
            WorkspaceDraftProvisioningOriginal, WorkspaceDraftReservation, WorkspaceDraftSettings,
        },
        provisioning::{WorkspaceReservationRecord, WorkspaceReservationState},
    },
};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use octarium_protocol::RequestId;
use octarium_wire::workspace::provisioning::{
    WireWorkspaceExecutionReply, WireWorkspaceExecutionState, WireWorkspaceProvisioningReply,
    WireWorkspaceReservationOriginal, WireWorkspaceReservationRecord,
};

/// A failure before receipt correlation. The host supplies the display detail
/// for endpoint and transport failures.
pub enum ReceiptError {
    Operation(BackendError),
    Unavailable(String),
}
impl std::fmt::Display for ReceiptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Operation(error) => write!(f, "the daemon refused the operation: {error}"),
            Self::Unavailable(detail) => f.write_str(detail),
        }
    }
}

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
pub struct ReservationOriginal {
    original: WorkspaceDraftProvisioningOriginal,
}
impl ReservationOriginal {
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

    pub fn observe_reply(
        &self,
        result: Result<WireWorkspaceProvisioningReply, ReceiptError>,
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
            Err(ReceiptError::Operation(error)) if error.code == ErrorCode::Busy => {
                WorkspaceProvisioningOutcome::Busy(error.detail)
            }
            Err(error) => WorkspaceProvisioningOutcome::Unknown(error.to_string()),
        }
    }
}

/// Historical native acceptance returned only after full original correlation.
/// These identities must never be adopted as a current runtime lease. This is
/// neither task completion nor authority to clear, import or resend a draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceNativeAcceptance {
    pub service: ServiceId,
    pub generation: u64,
    pub opening_incarnation: u64,
    pub request_id: String,
    pub dispatch_revision: u64,
}

#[derive(Debug)]
pub enum WorkspaceExecutionOutcome {
    Missing,
    /// No marker was observed. Never permission to retry an uncertain Execute.
    Reserved,
    Pending,
    Accepted(WorkspaceNativeAcceptance),
    Refused(BackendError),
    Busy(String),
    Unknown(String),
}

/// Immutable observation custody for the entire durable reservation, including
/// membership/revision/settings. It contains no connection or execution permit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecutionOriginal {
    reservation: WorkspaceReservation,
}
impl ExecutionOriginal {
    pub fn new(reservation: WorkspaceReservation) -> Result<Self, BackendError> {
        let original = Self { reservation };
        original
            .wire_record()
            .validate()
            .map_err(|error| error.to_api())?;
        Ok(original)
    }

    pub fn reservation(&self) -> &WorkspaceReservation {
        &self.reservation
    }

    pub fn wire_record(&self) -> WireWorkspaceReservationRecord {
        let record = &self.reservation;
        WireWorkspaceReservationRecord {
            original: WireWorkspaceReservationOriginal {
                intent: (&record.intent).into(),
                workspace: record.workspace.as_str().to_owned(),
                session: record.session.0.clone(),
            },
            state: record.state.into(),
            revision: record.revision,
            destination: (&record.destination).into(),
            membership_epoch: record.membership_epoch,
            effective_agent: record.effective_agent.clone(),
            effective_settings: (&record.effective_settings).into(),
        }
    }

    pub fn observe_reply(
        &self,
        result: Result<WireWorkspaceExecutionReply, ReceiptError>,
        executed: bool,
    ) -> WorkspaceExecutionOutcome {
        let reply = match result {
            Ok(reply) => reply,
            Err(ReceiptError::Operation(error)) if error.code == ErrorCode::Busy => {
                return WorkspaceExecutionOutcome::Busy(error.detail);
            }
            Err(error) => return WorkspaceExecutionOutcome::Unknown(error.to_string()),
        };
        if let Err(error) = reply.validate() {
            return WorkspaceExecutionOutcome::Unknown(error.to_string());
        }
        if reply.operation != self.reservation.intent.operation.as_str() {
            return WorkspaceExecutionOutcome::Unknown(
                "execution reply names another operation".into(),
            );
        }
        if let Some(record) = reply.record {
            // Decode once at this boundary, dropping the omitted daemon-owned
            // namespace. Equality includes every durable reservation field.
            let client = octarium_api::workspace::provisioning::WorkspaceProvisioningClient::parse(
                OMITTED_CLIENT,
            )
            .expect("literal omitted client");
            match record.to_api(client).map(WorkspaceReservation::from) {
                Ok(record) if record == self.reservation => {}
                _ => {
                    return WorkspaceExecutionOutcome::Unknown(
                        "execution receipt differs from the captured complete reservation".into(),
                    );
                }
            }
        }
        match reply.execution {
            WireWorkspaceExecutionState::Missing if !executed => WorkspaceExecutionOutcome::Missing,
            WireWorkspaceExecutionState::Missing => WorkspaceExecutionOutcome::Unknown(
                "execute returned no durable reservation; inspect without replay".into(),
            ),
            WireWorkspaceExecutionState::Reserved => WorkspaceExecutionOutcome::Reserved,
            WireWorkspaceExecutionState::Pending => WorkspaceExecutionOutcome::Pending,
            WireWorkspaceExecutionState::AcceptedInProcess {
                service,
                generation,
                opening_incarnation,
                request_id,
                dispatch_revision,
            } => match service.to_api() {
                Ok(service) => WorkspaceExecutionOutcome::Accepted(WorkspaceNativeAcceptance {
                    service,
                    generation,
                    opening_incarnation,
                    request_id,
                    dispatch_revision,
                }),
                Err(error) => WorkspaceExecutionOutcome::Unknown(error.to_string()),
            },
            WireWorkspaceExecutionState::Unknown { error } => {
                WorkspaceExecutionOutcome::Unknown(error.detail)
            }
            WireWorkspaceExecutionState::Refused { error } => {
                WorkspaceExecutionOutcome::Refused(error.to_api())
            }
        }
    }
}

pub fn draft_execution(id: &RequestId) -> Result<WorkspaceDraftExecution, BackendError> {
    let execution = WorkspaceDraftExecution {
        backend: BackendId::parse(&id.backend)
            .map_err(|error| BackendError::new(ErrorCode::InvalidInput, error))?,
        service_epoch: id.epoch.0,
        sequence: id.sequence,
    };
    execution.validate()?;
    Ok(execution)
}
