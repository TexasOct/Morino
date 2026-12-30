//! Scope, VCS summary, and workspace-lane lookup helpers for `MorinoRuntime`.

use std::{collections::HashMap, rc::Rc, sync::Arc};

use morino_api::WorkspaceKey;
use morino_domain::workspace::ProjectId;
use morino_ui_surface::plugin::{WorkspaceVcsService, WorkspaceVcsSummary};
use morino_ui_workspace::snapshot::Snapshot;

use crate::{
    core::client::{ClientCore, ClientLink},
    runtime::{Connection, WorkspaceHandle},
};

pub(super) fn current_vcs_summaries(
    core: &ClientCore,
    snapshot: &Snapshot,
) -> HashMap<WorkspaceKey, WorkspaceVcsSummary> {
    let frame = core.surface.frame.borrow();
    let Some(vcs) = frame
        .state()
        .services()
        .services
        .service::<WorkspaceVcsService>()
    else {
        return HashMap::new();
    };
    let mut map = vcs.0.summaries();
    if let Some((ws, summary)) = vcs.0.observed_summary(
        snapshot.connected,
        snapshot.request,
        snapshot.registry_request,
        snapshot.selected.as_ref(),
        snapshot.registry_service.as_ref(),
    ) {
        map.insert(ws, summary);
    }
    map
}

pub(super) fn browse_error_json(message: &str) -> String {
    serde_json::json!({
        "ok": false,
        "error": message,
        "entries": [],
    })
    .to_string()
}

/// Resolves the live acquired workspace as a plugin-agnostic `WorkspaceAccess` handle.
///
/// Must be called synchronously before any `.await`.
pub(in crate::bridge) fn resolve_workspace_access(
    workspace_key: Option<&str>,
) -> Result<Arc<dyn morino_ui_core::runtime::scope::WorkspaceAccess>, String> {
    resolve_workspace(workspace_key).map(|workspace| {
        let access: Arc<dyn morino_ui_core::runtime::scope::WorkspaceAccess> = workspace;
        access
    })
}

/// Resolves the live acquired `RemoteWorkspace` for `workspace_key` (or the
/// currently selected workspace when omitted).
///
/// Must be called synchronously before any `.await`.
pub(in crate::bridge) fn resolve_workspace(
    workspace_key: Option<&str>,
) -> Result<Arc<crate::ipc::backend::RemoteWorkspace>, String> {
    let raw_key = match workspace_key.filter(|k| !k.trim().is_empty()) {
        Some(key) => key.to_owned(),
        None => nsh_core::prelude::global::<super::WorkspaceBridgeSnapshot>()
            .get_untracked()
            .selected_workspace_key
            .ok_or_else(|| "No workspace selected".to_owned())?,
    };
    let key: WorkspaceKey = serde_json::from_str(&raw_key)
        .map_err(|error| format!("Invalid workspace key: {error}"))?;
    let connection =
        ClientCore::active_connection().ok_or_else(|| "Daemon connection not active".to_owned())?;
    connection
        .workspace_lanes
        .try_live(&key)
        .ok_or_else(|| "Workspace lane is not ready yet".to_owned())
}

pub(super) fn active_registry_scope() -> Option<(
    Rc<Connection>,
    WorkspaceHandle,
    Snapshot,
    morino_api::ServiceId,
    u64,
)> {
    let connection = ClientCore::active_connection()?;
    let snapshot = ClientCore::latest_snapshot()?;
    let service = snapshot.registry_service.clone().or_else(|| {
        snapshot
            .daemons
            .iter()
            .find(|daemon| daemon.connected && daemon.primary)
            .and_then(|daemon| daemon.service.clone())
    })?;
    let request = snapshot.request;
    if !snapshot.matches_registry(request, &service) {
        return None;
    }
    let handle = connection.feature::<WorkspaceHandle>()?.clone();
    Some((connection, handle, snapshot, service, request))
}

pub(super) fn project_host_and_id(id: &str) -> Option<(Option<&str>, ProjectId)> {
    let (host_key, path) = match id.split_once("::") {
        Some((host, path)) if !host.is_empty() => (Some(host), path),
        Some((_, path)) => (None, path),
        None => (None, id),
    };
    let project = ProjectId::from_persisted_path(std::path::Path::new(path)).ok()?;
    Some((host_key, project))
}

pub(super) fn registry_scope_for_host(
    host_key: Option<&str>,
) -> Option<(
    Rc<Connection>,
    WorkspaceHandle,
    Snapshot,
    morino_api::ServiceId,
    u64,
    Option<morino_api::snapshots::RegistryVersion>,
)> {
    let connection = ClientCore::active_connection()?;
    let snapshot = ClientCore::latest_snapshot()?;
    let handle = connection.feature::<WorkspaceHandle>()?.clone();
    if let Some(host_key) = host_key
        && !snapshot.daemons.is_empty()
    {
        let daemon = snapshot
            .daemons
            .iter()
            .find(|daemon| daemon.key == host_key && daemon.connected)?;
        let service = daemon.service.clone()?;
        return Some((
            connection,
            handle,
            snapshot.clone(),
            service,
            snapshot.request,
            daemon.registry_version.clone(),
        ));
    }
    let service = snapshot.registry_service.clone().or_else(|| {
        snapshot
            .daemons
            .iter()
            .find(|daemon| daemon.connected && daemon.primary)
            .and_then(|daemon| daemon.service.clone())
    })?;
    let request = snapshot.request;
    if !snapshot.matches_registry(request, &service) {
        return None;
    }
    let version = snapshot.registry_version.clone();
    Some((connection, handle, snapshot, service, request, version))
}

pub(super) fn registry_scope_for_backend(
    backend: &morino_api::BackendId,
) -> Option<(
    Rc<Connection>,
    WorkspaceHandle,
    Snapshot,
    morino_api::ServiceId,
    u64,
    Option<morino_api::snapshots::RegistryVersion>,
)> {
    let connection = ClientCore::active_connection()?;
    let snapshot = ClientCore::latest_snapshot()?;
    let handle = connection.feature::<WorkspaceHandle>()?.clone();
    if !snapshot.daemons.is_empty() {
        let daemon = snapshot.daemons.iter().find(|daemon| {
            daemon.connected
                && (daemon
                    .service
                    .as_ref()
                    .is_some_and(|service| &service.backend == backend)
                    || daemon.verified_backend.as_ref() == Some(backend))
        })?;
        let service = daemon.service.clone()?;
        return Some((
            connection,
            handle,
            snapshot.clone(),
            service,
            snapshot.request,
            daemon.registry_version.clone(),
        ));
    }
    let service = snapshot.registry_service.clone()?;
    let request = snapshot.request;
    if !snapshot.matches_registry(request, &service) {
        return None;
    }
    let version = snapshot.registry_version.clone();
    Some((connection, handle, snapshot, service, request, version))
}

pub(in crate::bridge) fn project_path_from_id(id: &str) -> Option<ProjectId> {
    project_host_and_id(id).map(|(_, project)| project)
}

pub(super) fn handle_workspace_switch(link: &ClientLink, path: &str) -> bool {
    let Some(connection) = &link.connection else {
        return false;
    };
    let target = std::path::Path::new(path);
    if target.as_os_str().is_empty() {
        return false;
    }
    let existing = link
        .model
        .with_untracked(|m| m.unique_workspace_for_project_path(target));
    match existing {
        Some(key) => connection.select_with_hints(key, Vec::new()).is_ok(),
        None => {
            if let Some((request, service)) =
                link.model.with_untracked(|m| m.current_registry_scope())
            {
                connection
                    .add_project(target.to_path_buf(), request, service)
                    .is_ok()
            } else {
                false
            }
        }
    }
}
