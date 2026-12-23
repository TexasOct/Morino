//! Compact client-local receipt and may-have-sent facts. Neither is a permit.
use octarium_domain::{
    session::{identity::SessionId, settings::SessionOptionChange},
    workspace::WorkspaceId,
};
use serde::{Deserialize, Deserializer, Serialize};

use super::{
    ClientWindowId, WorkspaceDraft, WorkspaceDraftAgent, WorkspaceDraftId, WorkspaceDraftIntent,
    WorkspaceDraftModel, WorkspaceDraftProposal, WorkspaceDraftSettings, WorkspaceProvisioningId,
    invalid,
};
use crate::{
    error::BackendError,
    identity::{BackendId, SessionKey, WorkspaceKey},
    workspace::provisioning::WorkspaceReservationState,
};

/// Non-original fields of a fully correlated reservation reply. The producer
/// must compare the COMPLETE reply with the frozen original before projection.
/// The document already owns that original and proposal; do not copy the body
/// here or persist a fabricated daemon authentication namespace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftReservation {
    pub state: WorkspaceReservationState,
    pub revision: u64,
    #[serde(deserialize_with = "strict_destination")]
    pub destination: SessionKey,
    pub membership_epoch: u64,
    pub effective_agent: String,
    #[serde(deserialize_with = "strict_settings")]
    pub effective_settings: WorkspaceDraftSettings,
}
impl WorkspaceDraftReservation {
    pub fn validate_against(
        &self,
        intent: &WorkspaceDraftIntent,
        proposal: &WorkspaceDraftProposal,
    ) -> Result<(), BackendError> {
        crate::workspace::provisioning::validate_original(intent, &proposal.session)?;
        if proposal.operation != intent.operation {
            return Err(invalid("invalid client reservation correlation"));
        }
        self.validate_destination(intent, proposal)
    }

    pub(super) fn validate_destination(
        &self,
        intent: &WorkspaceDraftIntent,
        proposal: &WorkspaceDraftProposal,
    ) -> Result<(), BackendError> {
        if self.revision == 0
            || self.membership_epoch != self.revision
            || self.destination.workspace.backend != intent.target.backend
            || self.destination.workspace.workspace != proposal.workspace
            || self.destination.session != proposal.session
            || !matches!(&intent.target.agent, WorkspaceDraftAgent::Session { agent }
                if agent == &self.effective_agent)
            || self.effective_settings != intent.target.settings
        {
            return Err(invalid("invalid client reservation correlation"));
        }
        Ok(())
    }
}

/// Exact original Execute transport identity, appended BEFORE consuming the live
/// prepared request. It records possible delivery, not native acceptance. It is
/// never converted back into a prepared request, even when Inspect says Missing
/// or Reserved. A document without this fact is not execution authority either.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftExecution {
    pub backend: BackendId,
    #[serde(with = "epoch")]
    pub service_epoch: u128,
    pub sequence: u64,
}
impl WorkspaceDraftExecution {
    pub fn validate(&self) -> Result<(), BackendError> {
        if self.service_epoch == 0 || self.sequence == 0 {
            return Err(invalid("invalid client execution request identity"));
        }
        Ok(())
    }

    pub fn validate_against(
        &self,
        reservation: &WorkspaceDraftReservation,
    ) -> Result<(), BackendError> {
        self.validate()?;
        if self.backend != reservation.destination.workspace.backend {
            return Err(invalid("client execution belongs to another backend"));
        }
        Ok(())
    }
}

/// Historical evidence from a native Prompt acknowledgement after correlating
/// the complete reservation. The native service epoch and request ID belong
/// to the workspace runtime, independently of the Execute connection identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftAcceptance {
    pub operation: WorkspaceProvisioningId,
    #[serde(deserialize_with = "strict_destination")]
    pub destination: SessionKey,
    #[serde(with = "epoch")]
    pub service_epoch: u128,
    pub generation: u64,
    pub opening_incarnation: u64,
    pub request_id: String,
    pub dispatch_revision: u64,
}
impl WorkspaceDraftAcceptance {
    pub(super) fn validate_against(
        &self,
        proposal: &WorkspaceDraftProposal,
        reservation: &WorkspaceDraftReservation,
    ) -> Result<(), BackendError> {
        if self.operation != proposal.operation || self.destination != reservation.destination {
            return Err(invalid("invalid client native acceptance correlation"));
        }
        self.validate_identity(reservation.revision)
    }

    fn validate_identity(&self, reservation_revision: u64) -> Result<(), BackendError> {
        if reservation_revision == 0
            || self.service_epoch == 0
            || self.generation == 0
            || self.opening_incarnation == 0
            || self.request_id.is_empty()
            || self.request_id.len() > 4096
            || self.request_id.chars().any(char::is_control)
            || self.dispatch_revision <= reservation_revision
        {
            return Err(invalid("invalid client native acceptance correlation"));
        }
        Ok(())
    }
}

/// Destination-local evidence for one delivered first prompt. This carries no
/// editable payload and confers no authority to send or open a session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDraftHandoff {
    window: ClientWindowId,
    draft: WorkspaceDraftId,
    source_revision: u64,
    reservation_revision: u64,
    acceptance: WorkspaceDraftAcceptance,
}
impl WorkspaceDraftHandoff {
    pub fn from_source(source: &WorkspaceDraft) -> Result<Self, BackendError> {
        source.validate()?;
        let (Some(intent), Some(reservation), Some(acceptance)) =
            (&source.intent, &source.reservation, &source.acceptance)
        else {
            return Err(invalid("workspace draft has no retained native acceptance"));
        };
        Ok(Self {
            window: source.window.clone(),
            draft: source.draft.clone(),
            source_revision: intent.source_revision,
            reservation_revision: reservation.revision,
            acceptance: acceptance.clone(),
        })
    }

    pub fn destination(&self) -> &SessionKey {
        &self.acceptance.destination
    }

    pub fn acceptance(&self) -> &WorkspaceDraftAcceptance {
        &self.acceptance
    }

    pub(super) fn validate_source(
        &self,
        window: &ClientWindowId,
        intent: &WorkspaceDraftIntent,
        proposal: &WorkspaceDraftProposal,
        reservation: &WorkspaceDraftReservation,
    ) -> Result<(), BackendError> {
        if &self.window != window
            || self.draft != intent.draft
            || self.source_revision != intent.source_revision
            || self.reservation_revision != reservation.revision
        {
            return Err(invalid("workspace handoff changed its source"));
        }
        self.acceptance.validate_against(proposal, reservation)
    }

    pub fn validate_for(&self, key: &SessionKey) -> Result<(), BackendError> {
        if self.source_revision == 0 || self.destination() != key {
            return Err(invalid(
                "invalid workspace draft handoff destination or source revision",
            ));
        }
        self.acceptance.validate_identity(self.reservation_revision)
    }
}

// Keep the local receipt strict without changing shared key/settings decoders
// used by older documents and other transports.
fn strict_destination<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SessionKey, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Workspace {
        backend: BackendId,
        workspace: WorkspaceId,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Destination {
        workspace: Workspace,
        session: SessionId,
    }
    let value = Destination::deserialize(deserializer)?;
    Ok(SessionKey {
        workspace: WorkspaceKey {
            backend: value.workspace.backend,
            workspace: value.workspace.workspace,
        },
        session: value.session,
    })
}
fn strict_settings<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<WorkspaceDraftSettings, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Settings {
        #[serde(deserialize_with = "required")]
        model: Option<WorkspaceDraftModel>,
        #[serde(deserialize_with = "required")]
        thinking: Option<String>,
        #[serde(default)]
        options: Vec<SessionOptionChange>,
    }
    let value = Settings::deserialize(deserializer)?;
    Ok(WorkspaceDraftSettings {
        model: value.model,
        thinking: value.thinking,
        options: value.options,
    })
}
fn required<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<T, D::Error> {
    T::deserialize(deserializer)
}

// A new strict document has no integer epoch legacy. Decimal strings preserve
// full u128 values even through JSON value/tagged-content intermediates.
mod epoch {
    use serde::{Deserialize, Deserializer, Serializer, de};

    pub(super) fn serialize<S: Serializer>(value: &u128, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<u128, D::Error> {
        let value = String::deserialize(deserializer)?;
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(de::Error::custom("invalid client execution epoch"));
        }
        value.parse().map_err(de::Error::custom)
    }
}
