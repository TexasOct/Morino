//! Durable first-Send reservation facts, not execution or acceptance authority.
use octarium_domain::{session::identity::SessionId, workspace::WorkspaceId};
use serde::{Deserialize, Deserializer, Serialize, de};

use crate::{
    error::{BackendError, ErrorCode},
    identity::SessionKey,
    workspace::drafts::{
        WorkspaceDraftAgent, WorkspaceDraftIntent, WorkspaceDraftPayload, WorkspaceDraftSettings,
        WorkspaceDraftTarget, validate_payload, validate_target,
    },
};

mod native_ack;
pub use native_ack::WorkspaceNativeAckReceipt;

#[cfg(test)]
mod tests;

pub const MAX_WORKSPACE_RESERVATIONS: usize = 64;
pub const MAX_BACKEND_REGISTRY_BYTES: usize = 32 * 1024 * 1024;

/// Opaque stable correlation supplied by a trusted backend caller AFTER authentication.
/// Parsing this value does not authenticate anyone. Never accept it as wire authority.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(transparent)]
pub struct WorkspaceProvisioningClient(String);
impl WorkspaceProvisioningClient {
    pub fn parse(value: impl Into<String>) -> Result<Self, &'static str> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 128
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        {
            return Err("invalid provisioning client correlation");
        }
        Ok(Self(value))
    }
}
impl<'de> Deserialize<'de> for WorkspaceProvisioningClient {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(d)?).map_err(de::Error::custom)
    }
}

/// Allocate these once alongside the original intent, retain across uncertain IO.
/// Missing is never permission to replace this proposal with different identities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceReservationRequest {
    pub client: WorkspaceProvisioningClient,
    pub intent: WorkspaceDraftIntent,
    pub workspace: WorkspaceId,
    pub session: SessionId,
}
impl WorkspaceReservationRequest {
    pub fn validate(&self) -> Result<(), BackendError> {
        validate_original(&self.intent, &self.session)
    }
}

/// Shared structural validation without inventing an authenticated client.
/// Capability and product support remain separate backend preflight decisions.
pub(crate) fn validate_original(
    intent: &WorkspaceDraftIntent,
    session: &SessionId,
) -> Result<(), BackendError> {
    validate_input_parts(&intent.target, &intent.payload, session)?;
    if intent.source_revision == 0 || intent.payload.is_empty() {
        return Err(BackendError::new(
            ErrorCode::InvalidInput,
            "invalid provisioning original",
        ));
    }
    Ok(())
}

pub(crate) fn validate_input_parts(
    target: &WorkspaceDraftTarget,
    payload: &WorkspaceDraftPayload,
    session: &SessionId,
) -> Result<(), BackendError> {
    validate_reservation_identity(target, session)?;
    validate_target(target)?;
    validate_payload(payload)
}

pub(super) fn validate_reservation_identity(
    target: &WorkspaceDraftTarget,
    session: &SessionId,
) -> Result<(), BackendError> {
    // Match durable registry identities, not editable labels. Whitespace in a
    // session identity is significant, as it is in the original registry.
    if !crate::identity::is_durable_session_id(session)
        || matches!(&target.agent, WorkspaceDraftAgent::Session { agent }
            if agent.is_empty() || agent.len() > 128
                || !agent.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b)))
    {
        return Err(BackendError::new(
            ErrorCode::InvalidInput,
            "invalid reservation session or agent identity",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceReservationState {
    Reserved,
}

/// Immutable historical reservation; no field claims native startup, Send,
/// execution permission, handoff, or downstream acceptance. Duplicates are reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceReservationRecord {
    pub original: WorkspaceReservationRequest,
    pub state: WorkspaceReservationState,
    pub revision: u64,
    pub destination: SessionKey,
    pub membership_epoch: u64,
    pub effective_agent: String,
    pub effective_settings: WorkspaceDraftSettings,
}
impl WorkspaceReservationRecord {
    pub fn validate(&self) -> Result<(), BackendError> {
        self.original.validate()?;
        let target = &self.original.intent.target;
        if self.revision == 0
            || self.membership_epoch != self.revision
            || self.destination.workspace.backend != target.backend
            || self.destination.workspace.workspace != self.original.workspace
            || self.destination.session != self.original.session
            || !matches!(&target.agent, WorkspaceDraftAgent::Session { agent }
                if agent == &self.effective_agent)
            || target.settings != self.effective_settings
        {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "invalid reservation correlation",
            ));
        }
        Ok(())
    }
}

/// Append-only observation that a reserved original's first dispatch slot was
/// durably consumed. It is NOT a runtime lease, native acceptance or permission
/// to send. Reads, duplicate calls and restart recovery cannot recreate a winner.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceDispatchArmed {
    pub client: WorkspaceProvisioningClient,
    pub operation: crate::workspace::drafts::WorkspaceProvisioningId,
    pub reservation_revision: u64,
    pub revision: u64,
}
impl WorkspaceDispatchArmed {
    pub fn validate_against(
        &self,
        record: &WorkspaceReservationRecord,
    ) -> Result<(), BackendError> {
        record.validate()?;
        if self.client != record.original.client
            || self.operation != record.original.intent.operation
            || self.reservation_revision != record.revision
            || self.revision <= self.reservation_revision
        {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "invalid provisioning dispatch correlation",
            ));
        }
        Ok(())
    }
}

/// Trusted, side-effect-free host policy, not serialized capability/authentication
/// evidence. Runs outside registry locks, so it may read a registry snapshot or
/// re-enter read-only discovery; those observations are not authority. Must reject
/// unknown/unavailable agents, unsupported attachments and settings using
/// cached/discovered facts; must never spawn or send input. After this returns, the
/// committing transaction revalidates backend/project registration, destination,
/// duplicate/conflict and capacity.
pub trait WorkspaceReservationPreflight {
    fn validate_session(
        &self,
        agent: &str,
        settings: &WorkspaceDraftSettings,
        payload: &WorkspaceDraftPayload,
    ) -> Result<(), BackendError>;
}
