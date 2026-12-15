//! Durable historical native acknowledgement, never dispatch or replay authority.
use octarium_domain::session::identity::SessionId;
use serde::{Deserialize, Serialize};

use super::{WorkspaceDispatchArmed, WorkspaceReservationRecord};
use crate::{
    error::{BackendError, ErrorCode},
    identity::{BackendId, RuntimeLease, ServiceId, SessionKey, WorkspaceKey},
};

/// Flat, strict correlation avoids treating a deserializable runtime lease as
/// authority. Epochs are decimal strings so tagged JSON intermediates are lossless.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceNativeAckReceipt {
    pub armed: WorkspaceDispatchArmed,
    pub backend: BackendId,
    pub workspace: octarium_domain::workspace::WorkspaceId,
    pub session: SessionId,
    #[serde(with = "epoch")]
    pub service_epoch: u128,
    pub generation: u64,
    pub opening_incarnation: u64,
    pub request_id: String,
    pub revision: u64,
}
impl WorkspaceNativeAckReceipt {
    pub fn validate_against(
        &self,
        record: &WorkspaceReservationRecord,
        armed: &WorkspaceDispatchArmed,
    ) -> Result<(), BackendError> {
        armed.validate_against(record)?;
        if &self.armed != armed
            || self.backend != record.destination.workspace.backend
            || self.workspace != record.destination.workspace.workspace
            || self.session != record.destination.session
            || self.service_epoch == 0
            || self.generation == 0
            || self.opening_incarnation == 0
            || self.request_id.is_empty()
            || self.request_id.len() > 4096
            || self.request_id.chars().any(char::is_control)
            || self.revision <= armed.revision
        {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "invalid native acknowledgement correlation",
            ));
        }
        Ok(())
    }

    /// Historical identity only, never a current service/runtime lease grant.
    pub fn historical_lease(&self) -> RuntimeLease {
        RuntimeLease {
            service: ServiceId {
                backend: self.backend.clone(),
                epoch: self.service_epoch,
            },
            session: SessionKey {
                workspace: WorkspaceKey {
                    backend: self.backend.clone(),
                    workspace: self.workspace.clone(),
                },
                session: self.session.clone(),
            },
            generation: self.generation,
        }
    }
}

mod epoch {
    use serde::{Deserializer, Serializer, de};
    pub(super) fn serialize<S: Serializer>(value: &u128, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }
    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<u128, D::Error> {
        let value = String::deserialize(deserializer)?;
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(de::Error::custom("invalid native acknowledgement epoch"));
        }
        value.parse().map_err(de::Error::custom)
    }
    use serde::Deserialize;
}
