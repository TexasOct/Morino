//! Shared wire outcome constructors for IPC dispatch and backend domain handlers.
use octarium_protocol::{ErrorBody, Outcome};
use octarium_wire::error::WireBackendError;
use serde::Serialize;

/// Serialize `value` into a completed operation outcome, reporting an encode failure if
/// serialization fails.
pub(crate) fn completed<T: Serialize>(value: &T) -> Outcome {
    match serde_json::to_value(value) {
        Ok(body) => Outcome::completed(body),
        Err(error) => Outcome::failed(ErrorBody::new(
            "encode_failed",
            format!("the daemon could not encode its answer: {error}"),
        )),
    }
}

/// Convert a typed wire backend error into a failed operation outcome.
pub(crate) fn failed(error: WireBackendError) -> Outcome {
    let code = serde_json::to_value(error.code)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned());
    Outcome::failed(ErrorBody::new(code, error.detail))
}
