//! Optional loopback listener settings through an authenticated management lane.
use octarium_api::{BackendError, ErrorCode, ServiceId};
use octarium_wire::{
    local_tls::{OPERATION_LOCAL_TLS_SETTINGS, WireLocalTlsSettings, WireLocalTlsStatus},
    schema_is_supported,
};

use crate::request::{RequestError, Requests};

pub fn settings(
    requests: &Requests,
    schema: u32,
    service: &ServiceId,
    enabled: Option<bool>,
) -> Result<bool, RequestError> {
    let status: WireLocalTlsStatus = requests.call(
        OPERATION_LOCAL_TLS_SETTINGS,
        serde_json::to_value(WireLocalTlsSettings {
            schema,
            service: service.into(),
            enabled,
        })?,
    )?;
    if !schema_is_supported(status.schema) {
        return Err(RequestError::Operation(BackendError::new(
            ErrorCode::Unsupported,
            "unsupported secure listener schema",
        )));
    }
    Ok(status.enabled)
}
