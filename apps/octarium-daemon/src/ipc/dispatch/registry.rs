//! Registry, project metadata, archive and catalog command dispatch.
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::{
    catalog::{WireRegisterProjectRequest, WireRegisterWorkspaceRequest},
    error::{WireBackendError, WireErrorCode},
    lifecycle::{
        WireProjectAgentSelected, WireProjectAgentSelectionRequest, WireProjectSettingsRequest,
        WireRegistrySnapshotRequest,
    },
};

use super::schema_mismatch;
use crate::{
    backend::state::DaemonState,
    ipc::outcome::{completed, failed},
};

pub(super) fn browser_links(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    use octarium_wire::workspace::browser_links::{BrowserLinksAction, BrowserLinksRequest};

    fn run(
        state: &DaemonState,
        origin: u64,
        args: serde_json::Value,
    ) -> Result<Vec<octarium_domain::workspace::SharedBrowserLink>, WireBackendError> {
        let args: BrowserLinksRequest = serde_json::from_value(args)
            .map_err(|_| WireBackendError::invalid("invalid workspace links request"))?;
        let workspace = args.workspace.to_api()?;
        let _admission = state.workspace_operation()?;
        state.with_leased_workspace(origin, &workspace, |_| Ok(()))?;
        let registry = state.member_registry();
        let change = match args.action {
            BrowserLinksAction::List => None,
            BrowserLinksAction::Share {
                id,
                url,
                expected_revision,
            } => Some((id, expected_revision, Some(url.for_sharing()))),
            BrowserLinksAction::Remove {
                id,
                expected_revision,
            } => Some((id, Some(expected_revision), None)),
        };
        if let Some((id, revision, url)) = change {
            registry
                .change_browser_link(&workspace.workspace, id, revision, url)
                .map_err(|error| WireBackendError::from(&error))?;
        }
        registry
            .browser_links(&workspace.workspace)
            .map_err(|error| WireBackendError::from(&error))
    }

    match run(state, origin, request.arguments.clone()) {
        Ok(links) => completed(&links),
        Err(error) => failed(error),
    }
}

pub(super) fn register_project(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload: WireRegisterProjectRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "register-project request: {error}"
                )));
            }
        };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return failed(WireBackendError::new(
            WireErrorCode::Unsupported,
            format!("wire schema {} is not served", payload.schema),
        ));
    }
    match state.register_project(
        payload.root.as_path(),
        payload.display_name,
        payload.description,
    ) {
        Ok(registered) => completed(&registered),
        Err(error) => failed(error),
    }
}

pub(super) fn register_workspace(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload: WireRegisterWorkspaceRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "register-workspace request: {error}"
                )));
            }
        };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return failed(WireBackendError::new(
            WireErrorCode::Unsupported,
            format!("wire schema {} is not served", payload.schema),
        ));
    }
    match state.register_workspace_with_checkout(&payload.definition, payload.worktree_base) {
        Ok(registered) => completed(&registered),
        Err(error) => failed(error),
    }
}

pub(super) fn project_branches(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let path: octarium_wire::ids::WirePath = match serde_json::from_value(request.arguments.clone())
    {
        Ok(path) => path,
        Err(error) => return failed(WireBackendError::invalid(error.to_string())),
    };
    match state.project_branches(path.as_path()) {
        Ok(branches) => completed(&branches),
        Err(error) => failed(error),
    }
}

pub(super) fn workspace_archives(state: &DaemonState, request: &OperationRequest) -> Outcome {
    match serde_json::from_value::<WireRegistrySnapshotRequest>(request.arguments.clone()) {
        Ok(payload) if octarium_wire::schema_is_supported(payload.schema) => {
            completed(&state.workspace_archives())
        }
        _ => failed(WireBackendError::invalid("invalid archive list request")),
    }
}

pub(super) fn set_workspace_archived(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    match serde_json::from_value(request.arguments.clone()) {
        Ok(payload) => match state.set_workspace_archived(origin, payload) {
            Ok(()) => completed(&()),
            Err(error) => failed(error),
        },
        Err(error) => failed(WireBackendError::invalid(error.to_string())),
    }
}

pub(super) fn set_host_name(state: &DaemonState, request: &OperationRequest) -> Outcome {
    match serde_json::from_value(request.arguments.clone()) {
        Ok(payload) => match state.set_host_name(payload) {
            Ok(()) => completed(&()),
            Err(error) => failed(error),
        },
        Err(_) => failed(WireBackendError::invalid("invalid host name request")),
    }
}

pub(super) fn set_project_archived(state: &DaemonState, request: &OperationRequest) -> Outcome {
    match serde_json::from_value(request.arguments.clone()) {
        Ok(payload) => match state.set_project_archived(payload) {
            Ok(()) => completed(&()),
            Err(error) => failed(error),
        },
        Err(_) => failed(WireBackendError::invalid("invalid project archive request")),
    }
}

pub(super) fn remove_project(
    state: &DaemonState,
    origin: u64,
    request: &OperationRequest,
) -> Outcome {
    match serde_json::from_value(request.arguments.clone()) {
        Ok(payload) => match state.remove_project_and_workspaces(origin, payload) {
            Ok(()) => completed(&()),
            Err(error) => failed(error),
        },
        Err(error) => failed(WireBackendError::invalid(error.to_string())),
    }
}

pub(super) fn remove_registry(state: &DaemonState, request: &OperationRequest) -> Outcome {
    match serde_json::from_value::<octarium_wire::registry::WireRegistryRemoval>(
        request.arguments.clone(),
    ) {
        Ok(payload) => match state.remove_registry(payload) {
            Ok(receipt) => completed(&receipt),
            Err(error) => failed(error),
        },
        Err(error) => failed(WireBackendError::invalid(format!(
            "registry removal: {error}"
        ))),
    }
}

pub(super) fn registry_command(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload: octarium_wire::catalog::WireRegistryCommandRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "registry.command request: {error}"
                )));
            }
        };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    let command = match octarium_api::Command::try_from(payload.command) {
        Ok(command) => command,
        Err(error) => return failed(error),
    };
    match state.registry_command(command) {
        Ok(result) => match octarium_wire::catalog::WireCommandResult::try_from(&result) {
            Ok(result) => completed(&result),
            Err(error) => failed(error),
        },
        Err(error) => failed(error),
    }
}

pub(super) fn client_import(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload: WireRegistrySnapshotRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "client.import request: {error}"
                )));
            }
        };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    match state.client_import() {
        Ok(artifact) => completed(&artifact),
        Err(error) => failed(error),
    }
}

pub(super) fn validate_project(request: &OperationRequest) -> Outcome {
    let payload = match serde_json::from_value::<octarium_wire::registry::WireProjectValidation>(
        request.arguments.clone(),
    ) {
        Ok(payload) => payload,
        Err(error) => {
            return failed(WireBackendError::invalid(format!(
                "project validation: {error}"
            )));
        }
    };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return failed(WireBackendError::invalid(
            "unsupported project validation schema",
        ));
    }
    let path = payload.path.to_path_buf();
    match crate::backend::files::validate(&path) {
        Ok(project) => completed(&octarium_wire::catalog::WireProjectMetadata::from(&project)),
        Err(error) => failed(error),
    }
}

pub(super) fn registry_authority(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload: WireRegistrySnapshotRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "registry.authority request: {error}"
                )));
            }
        };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    match state.registry_authority() {
        Ok(authority) => completed(&authority),
        Err(error) => failed(error),
    }
}

pub(super) fn registry_snapshot(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload: WireRegistrySnapshotRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "registry.snapshot request: {error}"
                )));
            }
        };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    match state.registry_snapshot() {
        Ok(snapshot) => completed(&snapshot),
        Err(error) => failed(error),
    }
}

pub(super) fn project_settings(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload: WireProjectSettingsRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "project.settings request: {error}"
                )));
            }
        };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    match state.project_settings(payload.project.as_path(), payload.agent) {
        Ok(settings) => completed(&settings),
        Err(error) => failed(error),
    }
}

pub(super) fn select_project_agent(state: &DaemonState, request: &OperationRequest) -> Outcome {
    let payload: WireProjectAgentSelectionRequest =
        match serde_json::from_value(request.arguments.clone()) {
            Ok(payload) => payload,
            Err(error) => {
                return failed(WireBackendError::invalid(format!(
                    "project.select_agent request: {error}"
                )));
            }
        };
    if !octarium_wire::schema_is_supported(payload.schema) {
        return schema_mismatch(payload.schema);
    }
    match state.select_project_agent(payload.project.as_path(), payload.agent.clone()) {
        Ok(()) => completed(&WireProjectAgentSelected {
            project: payload.project,
            agent: payload.agent,
        }),
        Err(error) => failed(error),
    }
}
