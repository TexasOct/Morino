//! Project, workspace, archive, and host-directory actions for `MorinoRuntime`.

use std::{
    rc::Rc,
    sync::{Mutex, TryLockError},
    time::Duration,
};

use morino_api::WorkspaceKey;
use morino_sync::PoisonExt;
use morino_ui_workspace::{
    archive::ArchiveProjection,
    runtime::rename::{
        Phase, ProjectCapture, RenameTicket, WorkspaceCapture, validate_name,
        validate_registry_name,
    },
    snapshot::RemoveProject,
};

use super::scope::{
    active_registry_scope, browse_error_json, handle_workspace_switch, project_host_and_id,
    registry_scope_for_backend, registry_scope_for_host,
};
use crate::{
    core::client::ClientCore,
    ipc::RegistryCommandObservation,
    runtime::{Connection, WorkspaceHandle},
};

pub(super) fn select_workspace(workspace_key: String) -> bool {
    if let Ok(key) = serde_json::from_str::<WorkspaceKey>(&workspace_key) {
        let Some(connection) = ClientCore::active_connection() else {
            return false;
        };
        return connection.select_with_hints(key, Vec::new()).is_ok();
    }
    let trimmed = workspace_key.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some(core) = ClientCore::current() else {
        return false;
    };
    handle_workspace_switch(&core.link, trimmed)
}

pub(super) fn add_project(path: String, host_key: Option<String>) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    let target_key = host_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let Some((connection, _handle, snapshot, service, request, _version)) =
        registry_scope_for_host(target_key)
    else {
        return false;
    };
    let is_local = snapshot
        .daemons
        .iter()
        .find(|daemon| daemon.connected && daemon.service.as_ref() == Some(&service))
        .is_some_and(|daemon| {
            matches!(
                daemon.endpoint,
                morino_ui_workspace::snapshot::DaemonEndpointSummary::Unix { .. }
            )
        });
    let root = if is_local && trimmed == "~" {
        std::env::var_os("HOME").map(std::path::PathBuf::from)
    } else if is_local {
        if let Some(rest) = trimmed.strip_prefix("~/") {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(rest))
        } else {
            Some(std::path::PathBuf::from(trimmed))
        }
    } else {
        Some(std::path::PathBuf::from(trimmed))
    };
    let Some(root) = root.filter(|path| path.is_absolute()) else {
        return false;
    };
    let Ok(receiver) = connection.add_project(root, request, service) else {
        return false;
    };
    connection.wake_worker();
    receiver
        .recv_timeout(Duration::from_secs(3))
        .ok()
        .and_then(Result::ok)
        .is_some()
}

pub(super) async fn create_project_folder(
    parent: String,
    name: String,
    host_key: Option<String>,
) -> Option<String> {
    let parent = parent.trim().to_owned();
    let name = name.trim().to_owned();
    if parent.is_empty() || name.is_empty() {
        return None;
    }
    let target_key = host_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let Some((connection, handle, _snapshot, service, request, _version)) =
        registry_scope_for_host(target_key)
    else {
        return None;
    };
    let Ok(receiver) = handle.host_create_directory(service.clone(), parent, name) else {
        return None;
    };
    connection.wake_worker();
    let created =
        nsh_core::element::blocking(move || receiver.recv_timeout(Duration::from_secs(15)).ok())
            .await
            .ok()
            .flatten()?
            .ok()?;
    let root = created.path.to_path_buf();
    let (connection, service, request) = match registry_scope_for_host(target_key) {
        Some((next_connection, _handle, _snapshot, next_service, next_request, _version)) => {
            (next_connection, next_service, next_request)
        }
        None => (connection, service, request),
    };
    let added = connection.add_project(root, request, service).ok()?;
    connection.wake_worker();
    let ok = nsh_core::element::blocking(move || {
        added
            .recv_timeout(Duration::from_secs(15))
            .ok()
            .and_then(Result::ok)
            .is_some()
    })
    .await
    .unwrap_or(false);
    ok.then_some(created.display_path)
}

pub(super) async fn clone_project_repository(
    url: String,
    parent: String,
    folder_name: Option<String>,
    host_key: Option<String>,
) -> Option<String> {
    let url = url.trim().to_owned();
    let parent = parent.trim().to_owned();
    let folder_name = folder_name
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    if url.is_empty() || parent.is_empty() {
        return None;
    }
    let target_key = host_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let Some((connection, handle, _snapshot, service, request, _version)) =
        registry_scope_for_host(target_key)
    else {
        return None;
    };
    let Ok(receiver) = handle.host_clone_repository(service.clone(), url, parent, folder_name)
    else {
        return None;
    };
    connection.wake_worker();
    let cloned =
        nsh_core::element::blocking(move || receiver.recv_timeout(Duration::from_secs(120)).ok())
            .await
            .ok()
            .flatten()?
            .ok()?;
    let root = cloned.path.to_path_buf();
    let (connection, service, request) = match registry_scope_for_host(target_key) {
        Some((next_connection, _handle, _snapshot, next_service, next_request, _version)) => {
            (next_connection, next_service, next_request)
        }
        None => (connection, service, request),
    };
    let added = connection.add_project(root, request, service).ok()?;
    connection.wake_worker();
    let ok = nsh_core::element::blocking(move || {
        added
            .recv_timeout(Duration::from_secs(15))
            .ok()
            .and_then(Result::ok)
            .is_some()
    })
    .await
    .unwrap_or(false);
    ok.then_some(cloned.display_path)
}

pub(super) async fn browse_host_directories(
    query: String,
    limit: Option<u32>,
    host_key: Option<String>,
) -> String {
    let target_key = host_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let Some((connection, handle, _snapshot, service, _request, _version)) =
        registry_scope_for_host(target_key)
    else {
        return browse_error_json("Not connected");
    };
    let Ok(receiver) =
        handle.host_browse_directories(service, query, limit.unwrap_or(30).clamp(1, 40))
    else {
        return browse_error_json("Directory browse unavailable");
    };
    connection.wake_worker();
    let reply =
        nsh_core::element::blocking(move || receiver.recv_timeout(Duration::from_secs(10)).ok())
            .await
            .ok()
            .flatten();
    match reply {
        Some(Ok(result)) => {
            let entries: Vec<serde_json::Value> = result
                .entries
                .into_iter()
                .map(|entry| {
                    serde_json::json!({
                        "path": entry.path.as_path().to_string_lossy(),
                        "displayPath": entry.display_path,
                        "name": entry.name,
                        "isGitRepo": entry.is_git_repo,
                    })
                })
                .collect();
            serde_json::json!({
                "ok": true,
                "homeDir": result.home_dir.as_path().to_string_lossy(),
                "defaultParentDir": result.default_parent_dir.as_path().to_string_lossy(),
                "entries": entries,
            })
            .to_string()
        }
        Some(Err(err)) => browse_error_json(&err),
        None => browse_error_json("Directory browse timed out"),
    }
}

pub(super) async fn pick_local_folder(
    title: Option<String>,
    button_label: Option<String>,
) -> Option<String> {
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let mut dialog = nsh_core::element::file_dialog();
        if let Some(title) = title.filter(|value| !value.trim().is_empty()) {
            dialog = dialog.title(title);
        }
        if let Some(label) = button_label.filter(|value| !value.trim().is_empty()) {
            dialog = dialog.button_label(label);
        }
        dialog
            .open_folder()
            .await
            .ok()
            .flatten()
            .map(|path| path.to_string_lossy().into_owned())
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (title, button_label);
        None
    }
}

pub(super) fn reveal_in_finder(path: String) -> bool {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(trimmed)
            .status()
            .is_ok_and(|status| status.success())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = trimmed;
        false
    }
}

pub(super) fn wait_for_rename_phase(mut phase: impl FnMut() -> Phase, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match phase() {
            Phase::Completed => return true,
            Phase::Failed(_) | Phase::Unknown(_) => return false,
            Phase::Pending => {}
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

async fn await_rename_ticket(
    connection: Rc<Connection>,
    ticket: RenameTicket<RegistryCommandObservation>,
) -> bool {
    connection.wake_worker();
    let completed = nsh_core::element::blocking(move || {
        wait_for_rename_phase(|| ticket.phase(), Duration::from_secs(15))
    })
    .await
    .unwrap_or(false);
    connection.wake_worker();
    completed
}

pub(super) async fn rename_project(project_id: String, name: String) -> bool {
    let Some((host_key, project)) = project_host_and_id(&project_id) else {
        return false;
    };
    if validate_registry_name(&name).is_err() {
        return false;
    }
    let Some((connection, handle, snapshot, service, request, version)) =
        registry_scope_for_host(host_key)
    else {
        return false;
    };
    let Some(row) = snapshot
        .projects_for_backend(&service.backend)
        .iter()
        .find(|row| row.id == project)
    else {
        return false;
    };
    let Some(version) = row.version.clone().or(version) else {
        return false;
    };
    let capture = ProjectCapture {
        request,
        service,
        project,
        title: row.title.clone(),
        version,
    };
    let Ok(ticket) = handle.rename_project(capture, name) else {
        return false;
    };
    await_rename_ticket(connection, ticket).await
}

pub(super) async fn rename_workspace(workspace_key: String, name: String) -> bool {
    let Ok(key) = serde_json::from_str::<WorkspaceKey>(&workspace_key) else {
        return false;
    };
    let Some((connection, handle, snapshot, service, request, _version)) =
        registry_scope_for_backend(&key.backend)
    else {
        return false;
    };
    let Some(row) = snapshot
        .workspaces_for_backend(&service.backend)
        .iter()
        .find(|row| row.key == key)
        .cloned()
    else {
        return false;
    };
    let Some(naming) = row.naming.clone() else {
        return false;
    };
    if validate_name(
        snapshot.workspaces_for_backend(&service.backend),
        &key,
        &name,
    )
    .is_err()
    {
        return false;
    }
    let capture = WorkspaceCapture {
        request,
        service,
        workspace: key,
        naming,
    };
    let Ok(ticket) = handle.rename_workspace(capture, name) else {
        return false;
    };
    await_rename_ticket(connection, ticket).await
}

static LAST_ARCHIVE_ERROR: Mutex<Option<String>> = Mutex::new(None);

fn set_last_archive_error(error: Option<String>) {
    *LAST_ARCHIVE_ERROR.lock_or_recover() = error;
}

pub(super) fn last_archive_error() -> Option<String> {
    LAST_ARCHIVE_ERROR.lock_or_recover().clone()
}

pub(super) async fn archive_workspace(workspace_key: String, archived: bool) -> bool {
    set_last_archive_error(None);
    let Ok(key) = serde_json::from_str::<WorkspaceKey>(&workspace_key) else {
        return false;
    };
    let Some(connection) = ClientCore::active_connection() else {
        set_last_archive_error(Some("Daemon connection not active".to_owned()));
        return false;
    };
    let Some(snapshot) = ClientCore::latest_snapshot() else {
        set_last_archive_error(Some("Workspace snapshot unavailable".to_owned()));
        return false;
    };
    let Some(handle) = connection.feature::<WorkspaceHandle>().cloned() else {
        set_last_archive_error(Some("Workspace runtime unavailable".to_owned()));
        return false;
    };
    let target = if !archived {
        let projection = ArchiveProjection::from_snapshot(&snapshot, "");
        projection
            .entries
            .into_iter()
            .find(|entry| entry.key == key)
            .map(|entry| (entry.request, entry.service, entry.key, entry.version))
    } else {
        None
    }
    .or_else(|| {
        snapshot
            .daemons
            .iter()
            .find(|d| {
                d.connected
                    && (d.service.as_ref().is_some_and(|s| s.backend == key.backend)
                        || d.verified_backend.as_ref() == Some(&key.backend))
            })
            .and_then(|daemon| {
                Some((
                    snapshot.request,
                    daemon.service.clone()?,
                    key.clone(),
                    daemon.registry_version.clone()?,
                ))
            })
    })
    .or_else(|| {
        let (_conn, _handle, active_snapshot, service, request) = active_registry_scope()?;
        let version = active_snapshot.registry_version?;
        Some((request, service, key, version))
    });
    let Some((request, service, key, version)) = target else {
        set_last_archive_error(Some("Host connection unavailable".to_owned()));
        return false;
    };
    let receiver =
        match handle.workspace_archive_with_reply(request, service, key, version, archived) {
            Ok(receiver) => receiver,
            Err(error) => {
                set_last_archive_error(Some(error));
                return false;
            }
        };
    connection.wake_worker();
    let outcome =
        nsh_core::element::blocking(move || receiver.recv_timeout(Duration::from_secs(20)).ok())
            .await
            .ok()
            .flatten();
    match outcome {
        Some(Ok(())) => {
            set_last_archive_error(None);
            true
        }
        Some(Err(error)) => {
            set_last_archive_error(Some(error));
            false
        }
        None => {
            set_last_archive_error(Some("Archive request timed out".to_owned()));
            false
        }
    }
}

pub(super) fn refresh_archives() -> bool {
    let Some(connection) = ClientCore::active_connection() else {
        return false;
    };
    let Some(snapshot) = ClientCore::latest_snapshot() else {
        return false;
    };
    let Some(handle) = connection.feature::<WorkspaceHandle>() else {
        return false;
    };
    let ok = if let Some((request, service)) = snapshot.archive_scope() {
        handle.workspace_archive(request, service, None).is_ok()
    } else {
        let Some((_connection, handle, _snapshot, service, request)) = active_registry_scope()
        else {
            return false;
        };
        handle.workspace_archive(request, service, None).is_ok()
    };
    if ok {
        connection.wake_worker();
    }
    ok
}

pub(super) async fn create_workspace(
    project_id: String,
    title: String,
    worktree_base: Option<String>,
    placeholder_name: Option<bool>,
) -> bool {
    let Some((host_key, project)) = project_host_and_id(&project_id) else {
        return false;
    };
    let Some((connection, handle, _snapshot, service, request, _version)) =
        registry_scope_for_host(host_key)
    else {
        return false;
    };
    let title = title.trim().to_owned();
    if title.is_empty() {
        return false;
    }
    let Ok(receipt) = handle.create_workspace_with_naming(
        request,
        service.clone(),
        project.clone(),
        title,
        worktree_base,
        placeholder_name.unwrap_or(false),
    ) else {
        return false;
    };
    connection.wake_worker();
    let resolved = nsh_core::element::blocking(move || {
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        loop {
            match receipt.try_lock() {
                Ok(mut slot) => {
                    if let Some(result) = slot.take() {
                        return Some(result);
                    }
                }
                Err(TryLockError::WouldBlock) => {}
                Err(_) => return None,
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    })
    .await
    .ok()
    .flatten();
    let Some(Ok((key, parent))) = resolved else {
        return false;
    };
    if parent != project || key.backend != service.backend {
        return false;
    }
    let Ok(select_request) = connection.select_provisioned(key.clone(), request, service, parent)
    else {
        return false;
    };
    connection.wake_worker();
    if let Some(core) = ClientCore::current() {
        let initial = {
            let frame = core.surface.frame.borrow();
            frame
                .state()
                .services()
                .services
                .service::<morino_ui_sessions::surface::WorkspaceInitialSession>()
        };
        if let Some(initial) = initial {
            initial.queue(key, select_request);
        }
    }
    true
}

pub(super) fn remove_project(project_id: String) -> bool {
    let Some((host_key, project)) = project_host_and_id(&project_id) else {
        return false;
    };
    let Some((connection, handle, _snapshot, service, request, Some(version))) =
        registry_scope_for_host(host_key)
    else {
        return false;
    };
    let ok = handle
        .remove_project(RemoveProject {
            request,
            service,
            project,
            version,
        })
        .is_ok();
    if ok {
        connection.wake_worker();
    }
    ok
}

pub(super) fn refresh_workspaces() -> bool {
    let Some(connection) = ClientCore::active_connection() else {
        return false;
    };
    let ok = if ClientCore::with_latest_snapshot(|snap| snap.is_some_and(|s| s.connected)) {
        connection.revalidate_now()
    } else {
        connection.reconnect().is_ok()
    };
    connection.probe_offline_daemons();
    ok
}
