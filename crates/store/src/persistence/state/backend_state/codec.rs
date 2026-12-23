//! Strict backend-state decoder accepting only [`BACKEND_STATE_VERSION`].

use octarium_api::workspace::provisioning::MAX_BACKEND_REGISTRY_BYTES;
use serde_json::Value;

use super::{BACKEND_STATE_VERSION, BackendState, BackendStateError};
use crate::persistence::MigrationError;

/// Decode one already size-bounded document. This never writes or replaces input.
pub fn decode_backend_state(bytes: &[u8]) -> Result<BackendState, MigrationError> {
    if bytes.len() > MAX_BACKEND_REGISTRY_BYTES {
        return Err(MigrationError::Encoding(
            "backend registry exceeds byte budget".into(),
        ));
    }
    let value: Value = serde_json::from_slice(bytes).map_err(encoding_error)?;
    let version = value
        .get("version")
        .and_then(Value::as_u64)
        .and_then(|version| u32::try_from(version).ok())
        .ok_or_else(|| MigrationError::Encoding("invalid backend-state version".into()))?;
    if version != BACKEND_STATE_VERSION {
        return Err(MigrationError::BackendValidation(
            BackendStateError::UnsupportedVersion(version),
        ));
    }
    let state: BackendState = serde_json::from_slice(bytes).map_err(encoding_error)?;
    state
        .validate()
        .map_err(MigrationError::BackendValidation)?;
    Ok(state)
}

fn encoding_error(error: serde_json::Error) -> MigrationError {
    MigrationError::Encoding(error.to_string())
}
