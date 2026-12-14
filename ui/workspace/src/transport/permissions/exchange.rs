//! Permission interest exchanges on the lane that owns the grant.
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    ids::WireWorkspaceKey,
    lifecycle::{
        OPERATION_PERMISSION_ACQUIRE, OPERATION_PERMISSION_RELEASE, WirePermissionAcquireRequest,
        WirePermissionGrant, WirePermissionReleaseRequest, WirePermissionReleased,
    },
};

use octarium_ui_core::ipc::request::{RequestError, Requests};

pub fn acquire(
    requests: &Requests,
    workspace: &WireWorkspaceKey,
) -> Result<WirePermissionGrant, RequestError> {
    requests.call(OPERATION_PERMISSION_ACQUIRE, acquire_arguments(workspace)?)
}

pub async fn acquire_async(
    requests: &Requests,
    workspace: &WireWorkspaceKey,
) -> Result<WirePermissionGrant, RequestError> {
    requests
        .call_async(OPERATION_PERMISSION_ACQUIRE, acquire_arguments(workspace)?)
        .await
}

pub fn release(requests: &Requests, grant: u64) -> Result<WirePermissionReleased, RequestError> {
    requests.call(OPERATION_PERMISSION_RELEASE, release_arguments(grant)?)
}

pub async fn release_async(
    requests: &Requests,
    grant: u64,
) -> Result<WirePermissionReleased, RequestError> {
    requests
        .call_async(OPERATION_PERMISSION_RELEASE, release_arguments(grant)?)
        .await
}

pub fn release_without_wait(requests: &Requests, grant: u64) -> Result<(), RequestError> {
    requests.send_without_wait(OPERATION_PERMISSION_RELEASE, release_arguments(grant)?)
}

fn acquire_arguments(workspace: &WireWorkspaceKey) -> Result<serde_json::Value, RequestError> {
    Ok(serde_json::to_value(WirePermissionAcquireRequest {
        schema: WIRE_SCHEMA_VERSION,
        workspace: workspace.clone(),
    })?)
}

fn release_arguments(grant: u64) -> Result<serde_json::Value, RequestError> {
    Ok(serde_json::to_value(WirePermissionReleaseRequest {
        schema: WIRE_SCHEMA_VERSION,
        grant,
    })?)
}
