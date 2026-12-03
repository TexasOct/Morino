//! Registry reads on the caller's authenticated connection.
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::WireRegistrySnapshot,
    lifecycle::{OPERATION_REGISTRY_SNAPSHOT, WireRegistrySnapshotRequest},
    registry::{OPERATION_REGISTRY_AUTHORITY, WireCapturedRegistryAuthority},
};

use crate::request::{RequestError, Requests};

pub fn authority(requests: &Requests) -> Result<WireCapturedRegistryAuthority, RequestError> {
    requests.call(OPERATION_REGISTRY_AUTHORITY, snapshot_arguments()?)
}

fn snapshot_arguments() -> Result<serde_json::Value, RequestError> {
    Ok(serde_json::to_value(WireRegistrySnapshotRequest {
        schema: WIRE_SCHEMA_VERSION,
    })?)
}

pub fn snapshot(requests: &Requests) -> Result<WireRegistrySnapshot, RequestError> {
    requests.call(OPERATION_REGISTRY_SNAPSHOT, snapshot_arguments()?)
}

pub async fn snapshot_async(requests: &Requests) -> Result<WireRegistrySnapshot, RequestError> {
    requests
        .call_async(OPERATION_REGISTRY_SNAPSHOT, snapshot_arguments()?)
        .await
}
