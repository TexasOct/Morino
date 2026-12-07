use super::*;

#[test]
fn unknown_wire_error_codes_are_protocol_incompatibility() {
    let error = operation_error(ErrorBody::new("future_error", "new daemon"));
    assert_eq!(error.code, ErrorCode::SynchronizationFailed);
    assert!(error.detail.contains("future_error"));
}

#[test]
fn a_stale_epoch_wire_code_maps_to_the_typed_stale_service_error() {
    let error = operation_error(ErrorBody::new("stale_epoch", "restarted"));
    assert_eq!(error.code, ErrorCode::StaleService);
}
