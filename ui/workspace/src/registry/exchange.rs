//! Registry reads on the caller's authenticated connection.
use std::path::Path;

use morino_api::{Command, ServiceId, WorkspaceKey, git::GitBranch, snapshots::RegistryVersion};
use morino_domain::workspace::ProjectId;
use morino_ui_core::ipc::request::{Receipt, RequestError, Requests};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    catalog::{
        OPERATION_REGISTRY_COMMAND, OPERATION_REGISTRY_PROJECT_BRANCHES,
        OPERATION_REGISTRY_REGISTER_PROJECT, OPERATION_REGISTRY_REGISTER_WORKSPACE, WireCommand,
        WireCommandResult, WireProjectMetadata, WireProjectRegistered, WireRegisterProjectRequest,
        WireRegisterWorkspaceRequest, WireRegistryCommandRequest, WireRegistrySnapshot,
        WireRegistryVersion, WireWorkspaceDefinition, WireWorkspaceRegistered,
    },
    git::WireGitBranch,
    ids::WirePath,
    lifecycle::{
        OPERATION_PROJECT_SELECT_AGENT, OPERATION_PROJECT_SETTINGS, OPERATION_REGISTRY_SNAPSHOT,
        WireProjectAgentSelected, WireProjectAgentSelectionRequest, WireProjectAgentSettings,
        WireProjectSettingsRequest, WireRegistrySnapshotRequest,
    },
    registry::{
        OPERATION_PROJECT_VALIDATE, OPERATION_REGISTRY_AUTHORITY, OPERATION_REMOVE_PROJECT,
        OPERATION_SET_HOST_NAME, OPERATION_SET_PROJECT_ARCHIVED, OPERATION_SET_WORKSPACE_ARCHIVED,
        OPERATION_WORKSPACE_ARCHIVES, WireCapturedRegistryAuthority, WireProjectValidation,
        WireRemoveProject, WireSetHostName, WireSetProjectArchived, WireSetWorkspaceArchived,
        WireWorkspaceArchives,
    },
};
use serde_json::Value;

pub fn project_branches(
    requests: &Requests,
    project: &ProjectId,
) -> Result<Vec<GitBranch>, RequestError> {
    let path = WirePath::from_path(project.as_path())
        .map_err(|error| RequestError::Operation(error.to_api()))?;
    let branches: Vec<WireGitBranch> = requests.call(
        OPERATION_REGISTRY_PROJECT_BRANCHES,
        serde_json::to_value(path)?,
    )?;
    branches
        .into_iter()
        .map(|branch| {
            GitBranch::try_from(branch).map_err(|error| RequestError::Operation(error.to_api()))
        })
        .collect()
}

/// Encoded registry mutation. Sending consumes the original arguments.
#[must_use]
pub struct RegistryCommand(Value);

impl RegistryCommand {
    pub fn encode(command: &Command) -> Result<Self, RequestError> {
        let command = WireCommand::try_from(command)
            .map_err(|error| RequestError::Operation(error.to_api()))?;
        let arguments = serde_json::to_value(WireRegistryCommandRequest {
            schema: WIRE_SCHEMA_VERSION,
            command,
        })?;
        Ok(Self(arguments))
    }

    pub fn call(self, requests: &Requests) -> Result<WireCommandResult, RequestError> {
        requests.call(OPERATION_REGISTRY_COMMAND, self.0)
    }

    pub fn call_at(
        self,
        requests: &Requests,
        sequence: u64,
    ) -> Result<WireCommandResult, RequestError> {
        self.start(requests, sequence)?.wait(requests)
    }

    pub async fn call_at_async(
        self,
        requests: &Requests,
        sequence: u64,
    ) -> Result<WireCommandResult, RequestError> {
        let receipt = self.start(requests, sequence)?;
        std::future::poll_fn(move |cx| receipt.poll_result(requests, cx)).await
    }

    fn start(self, requests: &Requests, sequence: u64) -> Result<Receipt, RequestError> {
        requests.start_call_at(sequence, OPERATION_REGISTRY_COMMAND, self.0, None)
    }
}

/// Send on the lane selected by the caller. A lost reply leaves the result uncertain.
pub fn register_workspace(
    requests: &Requests,
    definition: WireWorkspaceDefinition,
    worktree_base: Option<String>,
) -> Result<WireWorkspaceRegistered, RequestError> {
    register_workspace_with_naming(requests, definition, worktree_base, false)
}

/// Send on the lane selected by the caller with explicit placeholder naming provenance.
pub fn register_workspace_with_naming(
    requests: &Requests,
    definition: WireWorkspaceDefinition,
    worktree_base: Option<String>,
    placeholder_name: bool,
) -> Result<WireWorkspaceRegistered, RequestError> {
    let mut request = WireRegisterWorkspaceRequest::new(definition);
    request.worktree_base = worktree_base;
    request.placeholder_name = placeholder_name;
    requests.call(
        OPERATION_REGISTRY_REGISTER_WORKSPACE,
        serde_json::to_value(request)?,
    )
}

pub fn validate_project(
    requests: &Requests,
    path: WirePath,
) -> Result<WireProjectMetadata, RequestError> {
    let request = WireProjectValidation {
        schema: WIRE_SCHEMA_VERSION,
        path,
    };
    requests.call(OPERATION_PROJECT_VALIDATE, serde_json::to_value(request)?)
}

pub fn register_project_on_lane(
    requests: &Requests,
    path: WirePath,
    display_name: String,
    description: Option<String>,
) -> Result<WireProjectRegistered, RequestError> {
    let request = WireRegisterProjectRequest::new(path, display_name, description);
    requests.call(
        OPERATION_REGISTRY_REGISTER_PROJECT,
        serde_json::to_value(request)?,
    )
}

pub fn project_settings(
    requests: &Requests,
    project: WirePath,
    agent: Option<String>,
) -> Result<WireProjectAgentSettings, RequestError> {
    let request = WireProjectSettingsRequest {
        schema: WIRE_SCHEMA_VERSION,
        project,
        agent,
    };
    requests.call(OPERATION_PROJECT_SETTINGS, serde_json::to_value(request)?)
}

pub fn select_project_agent(
    requests: &Requests,
    project: WirePath,
    agent: String,
) -> Result<WireProjectAgentSelected, RequestError> {
    let request = WireProjectAgentSelectionRequest {
        schema: WIRE_SCHEMA_VERSION,
        project,
        agent,
    };
    requests.call(
        OPERATION_PROJECT_SELECT_AGENT,
        serde_json::to_value(request)?,
    )
}

pub fn authority(requests: &Requests) -> Result<WireCapturedRegistryAuthority, RequestError> {
    requests.call(OPERATION_REGISTRY_AUTHORITY, snapshot_arguments()?)
}

fn snapshot_arguments() -> Result<Value, RequestError> {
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
    if !morino_wire::schema_is_supported(response.schema) {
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
    project: &Path,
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
    project: &Path,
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

fn wire_project(project: &Path) -> Result<WirePath, RequestError> {
    WirePath::from_path(project).map_err(|error| RequestError::Unsupported(error.to_string()))
}

fn wire_version(version: RegistryVersion) -> WireRegistryVersion {
    WireRegistryVersion {
        generation: version.generation,
        revision: version.revision,
    }
}
