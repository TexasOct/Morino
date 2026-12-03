//! Registry reads on the caller's authenticated connection.
use octarium_api::{ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{
        OPERATION_REGISTRY_REGISTER_WORKSPACE, WireRegisterWorkspaceRequest, WireRegistrySnapshot,
        WireRegistryVersion, WireWorkspaceDefinition, WireWorkspaceRegistered,
    },
    ids::WirePath,
    lifecycle::{OPERATION_REGISTRY_SNAPSHOT, WireRegistrySnapshotRequest},
    registry::{
        OPERATION_REGISTRY_AUTHORITY, OPERATION_REMOVE_PROJECT, OPERATION_SET_HOST_NAME,
        OPERATION_SET_PROJECT_ARCHIVED, OPERATION_SET_WORKSPACE_ARCHIVED,
        OPERATION_WORKSPACE_ARCHIVES, WireCapturedRegistryAuthority, WireRemoveProject,
        WireSetHostName, WireSetProjectArchived, WireSetWorkspaceArchived, WireWorkspaceArchives,
    },
};

use crate::request::{RequestError, Requests};

/// Send on the lane selected by the caller. A lost reply leaves the result uncertain.
pub fn register_workspace(
    requests: &Requests,
    definition: WireWorkspaceDefinition,
    worktree_base: Option<String>,
) -> Result<WireWorkspaceRegistered, RequestError> {
    let mut request = WireRegisterWorkspaceRequest::new(definition);
    request.worktree_base = worktree_base;
    requests.call(
        OPERATION_REGISTRY_REGISTER_WORKSPACE,
        serde_json::to_value(request)?,
    )
}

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

pub fn archives(requests: &Requests) -> Result<WireWorkspaceArchives, RequestError> {
    let response: WireWorkspaceArchives =
        requests.call(OPERATION_WORKSPACE_ARCHIVES, snapshot_arguments()?)?;
    if !octarium_wire::schema_is_supported(response.schema) {
        return Err(RequestError::Unsupported(
            "Unsupported workspace archives response".into(),
        ));
    }
    Ok(response)
}

pub fn set_host_name(
    requests: &Requests,
    service: &ServiceId,
    version: RegistryVersion,
    name: String,
) -> Result<(), RequestError> {
    requests.call(
        OPERATION_SET_HOST_NAME,
        serde_json::to_value(WireSetHostName {
            schema: WIRE_SCHEMA_VERSION,
            service: service.into(),
            version: wire_version(version),
            name,
        })?,
    )
}

pub fn set_project_archived(
    requests: &Requests,
    service: &ServiceId,
    project: &std::path::Path,
    version: RegistryVersion,
    archived: bool,
) -> Result<(), RequestError> {
    requests.call(
        OPERATION_SET_PROJECT_ARCHIVED,
        serde_json::to_value(WireSetProjectArchived {
            schema: WIRE_SCHEMA_VERSION,
            service: service.into(),
            project: wire_project(project)?,
            version: wire_version(version),
            archived,
        })?,
    )
}

pub fn remove_project(
    requests: &Requests,
    service: &ServiceId,
    project: &std::path::Path,
    version: RegistryVersion,
) -> Result<(), RequestError> {
    requests.call(
        OPERATION_REMOVE_PROJECT,
        serde_json::to_value(WireRemoveProject {
            schema: WIRE_SCHEMA_VERSION,
            service: service.into(),
            project: wire_project(project)?,
            version: wire_version(version),
        })?,
    )
}

pub fn set_workspace_archived(
    requests: &Requests,
    service: &ServiceId,
    workspace: &WorkspaceKey,
    version: RegistryVersion,
    archived: bool,
) -> Result<(), RequestError> {
    requests.call(
        OPERATION_SET_WORKSPACE_ARCHIVED,
        serde_json::to_value(WireSetWorkspaceArchived {
            schema: WIRE_SCHEMA_VERSION,
            service: service.into(),
            workspace: workspace.into(),
            version: wire_version(version),
            archived,
        })?,
    )
}

fn wire_project(project: &std::path::Path) -> Result<WirePath, RequestError> {
    WirePath::from_path(project).map_err(|error| RequestError::Unsupported(error.to_string()))
}

fn wire_version(version: RegistryVersion) -> WireRegistryVersion {
    WireRegistryVersion {
        generation: version.generation,
        revision: version.revision,
    }
}
