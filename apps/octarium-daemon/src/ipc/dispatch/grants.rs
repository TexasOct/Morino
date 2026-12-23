//! Permission and queue-recovery grant custody dispatch.
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::{
    error::WireBackendError,
    lifecycle::{
        WirePermissionAcquireRequest, WirePermissionReleaseRequest, WireRecoveryAcquireRequest,
        WireRecoveryReleaseRequest,
    },
    schema_is_supported,
};

use super::schema_mismatch;
use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

pub(super) fn permission_acquire(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    let payload: WirePermissionAcquireRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "permission.acquire request: {error}"
                )));
            }
        };
    if !schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    match payload.workspace.to_api() {
        Ok(workspace) => match state.acquire_permission(origin, &workspace) {
            Ok(grant) => completed(&grant),
            Err(error) => failed(error),
        },
        Err(error) => failed(error),
    }
}

pub(super) fn permission_release(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    let payload: WirePermissionReleaseRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "permission.release request: {error}"
                )));
            }
        };
    if !schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    match state.release_permission(origin, payload.grant) {
        Ok(released) => completed(&released),
        Err(error) => failed(error),
    }
}

pub(super) fn recovery_acquire(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    let payload: WireRecoveryAcquireRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "recovery.acquire request: {error}"
                )));
            }
        };
    if !schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    match payload.workspace.to_api() {
        Ok(workspace) => match state.acquire_recovery(origin, &workspace) {
            Ok(grant) => completed(&grant),
            Err(error) => failed(error),
        },
        Err(error) => failed(error),
    }
}

pub(super) fn recovery_release(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    let payload: WireRecoveryReleaseRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "recovery.release request: {error}"
                )));
            }
        };
    if !schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    match state.release_recovery(origin, payload.grant) {
        Ok(released) => completed(&released),
        Err(error) => failed(error),
    }
}
