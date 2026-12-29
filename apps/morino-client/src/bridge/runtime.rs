//! Runtime and workspace snapshot bridge exported as `MorinoRuntime`.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, TryLockError},
    time::Duration,
};

use morino_api::WorkspaceKey;
use morino_domain::workspace::ProjectId;
use morino_ui_surface::{
    frame::WorkspaceStatusRollup,
    plugin::{WorkspaceVcsService, WorkspaceVcsSummary},
};
use morino_ui_workspace::{
    archive::ArchiveProjection,
    runtime::rename::{ProjectCapture, WorkspaceCapture, validate_name, validate_registry_name},
    snapshot::{RemoveProject, Snapshot},
};
use nsh_core::prelude::*;

use crate::runtime::{Connection, WorkspaceHandle};

mod projection;
#[cfg(test)]
mod tests;

pub(in crate::bridge) use projection::host_summary;
use projection::project_snapshot_with_statuses_and_vcs;
pub use projection::{HostSummary, RuntimeInfo, WorkspaceBridgeSnapshot};

thread_local! {
    static ACTIVE_CONNECTION: RefCell<Option<Rc<Connection>>> = const { RefCell::new(None) };
    static WORKSPACE_LOOP_STARTED: RefCell<bool> = const { RefCell::new(false) };
    static LATEST_SNAPSHOT: RefCell<Option<Snapshot>> = const { RefCell::new(None) };
    static LAST_WORKSPACE_STATUSES: RefCell<Option<WorkspaceStatusRollup>> =
        const { RefCell::new(None) };
    static LAST_VCS_SUMMARIES: RefCell<Option<HashMap<WorkspaceKey, WorkspaceVcsSummary>>> =
        const { RefCell::new(None) };
}

fn current_vcs_summaries(
    core: &crate::core::client::ClientCore,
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

pub(super) fn active_connection() -> Option<Rc<Connection>> {
    ACTIVE_CONNECTION.with(|slot| slot.borrow().as_ref().cloned())
}

pub(super) fn latest_snapshot() -> Option<Snapshot> {
    LATEST_SNAPSHOT.with(|slot| slot.borrow().clone())
}

pub(super) fn with_latest_snapshot<R>(f: impl FnOnce(Option<&Snapshot>) -> R) -> R {
    LATEST_SNAPSHOT.with(|slot| f(slot.borrow().as_ref()))
}

fn browse_error_json(message: &str) -> String {
    serde_json::json!({
        "ok": false,
        "error": message,
        "entries": [],
    })
    .to_string()
}

/// Runtime metadata, workspace connection lifecycle, and host actions for TSX.
#[module]
pub struct MorinoRuntime;

#[module]
impl MorinoRuntime {
    /// Returns static runtime and host metadata.
    pub fn info() -> RuntimeInfo {
        let host = if cfg!(target_os = "ios") {
            "ios"
        } else if cfg!(target_os = "android") {
            "android"
        } else if cfg!(feature = "gpui") {
            "gpui"
        } else {
            "appkit"
        };
        RuntimeInfo {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            host: host.to_owned(),
            platform: std::env::consts::OS.to_owned(),
            data_dir: crate::persistence::preferences::client_directory()
                .display()
                .to_string(),
            tsx_enabled: true,
        }
    }

    /// Starts (or reuses) the daemon workspace connection and returns a live reactive snapshot.
    pub fn start_workspace(
        auto_connect: Option<bool>,
        _cx: &mut ModuleCx,
    ) -> Signal<WorkspaceBridgeSnapshot> {
        let state = global::<WorkspaceBridgeSnapshot>();
        let should_connect = auto_connect.unwrap_or(true);
        if !should_connect {
            state.update(|snapshot| {
                if snapshot.link_phase.is_empty() {
                    snapshot.link_phase = "disconnected".to_owned();
                    snapshot.status = "offlinePreview".to_owned();
                }
            });
            return state;
        }
        let core = crate::core::client::ClientCore::ensure_for_tsx();
        let already_started = WORKSPACE_LOOP_STARTED.with(|flag| {
            let mut flag = flag.borrow_mut();
            if *flag {
                true
            } else {
                *flag = true;
                false
            }
        });
        if already_started {
            if let Some(snapshot) = core.link.model.with_untracked(|m| Some(m.clone())) {
                let statuses = core.surface.workspace_statuses();
                let vcs_summaries = untracked(|| current_vcs_summaries(&core, &snapshot));
                LATEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snapshot.clone()));
                LAST_WORKSPACE_STATUSES.with(|slot| *slot.borrow_mut() = Some(statuses.clone()));
                LAST_VCS_SUMMARIES.with(|slot| *slot.borrow_mut() = Some(vcs_summaries.clone()));
                state.set(project_snapshot_with_statuses_and_vcs(
                    &snapshot,
                    statuses,
                    &vcs_summaries,
                ));
            }
            return state;
        }
        ACTIVE_CONNECTION.with(|slot| *slot.borrow_mut() = core.link.connection.clone());
        let initial = core.link.model.with_untracked(|m| Some(m.clone()));
        if let Some(snapshot) = initial {
            let statuses = core.surface.workspace_statuses();
            let vcs_summaries = untracked(|| current_vcs_summaries(&core, &snapshot));
            LATEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snapshot.clone()));
            LAST_WORKSPACE_STATUSES.with(|slot| *slot.borrow_mut() = Some(statuses.clone()));
            LAST_VCS_SUMMARIES.with(|slot| *slot.borrow_mut() = Some(vcs_summaries.clone()));
            state.set(project_snapshot_with_statuses_and_vcs(
                &snapshot,
                statuses,
                &vcs_summaries,
            ));
        }
        effect(move || {
            let snapshot = core.link.model.with(|model| model.clone());
            let statuses = core.surface.workspace_statuses();
            let vcs_summaries = current_vcs_summaries(&core, &snapshot);
            LATEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = Some(snapshot.clone()));
            LAST_WORKSPACE_STATUSES.with(|slot| *slot.borrow_mut() = Some(statuses.clone()));
            LAST_VCS_SUMMARIES.with(|slot| *slot.borrow_mut() = Some(vcs_summaries.clone()));
            let next =
                project_snapshot_with_statuses_and_vcs(&snapshot, statuses, &vcs_summaries);
            spawn(async move {
                let _ = state.try_set(next);
            });
        });
        cleanup(move || {
            ACTIVE_CONNECTION.with(|slot| *slot.borrow_mut() = None);
            LATEST_SNAPSHOT.with(|slot| *slot.borrow_mut() = None);
            LAST_WORKSPACE_STATUSES.with(|slot| *slot.borrow_mut() = None);
            LAST_VCS_SUMMARIES.with(|slot| *slot.borrow_mut() = None);
            WORKSPACE_LOOP_STARTED.with(|flag| *flag.borrow_mut() = false);
        });
        state
    }

    /// Selects a workspace by its serialized `WorkspaceKey` string or opens
    /// a workspace checkout path (for example from Git worktree actions).
    pub fn select_workspace(workspace_key: String) -> bool {
        if let Ok(key) = serde_json::from_str::<WorkspaceKey>(&workspace_key) {
            return ACTIVE_CONNECTION.with(|slot| {
                let Some(connection) = slot.borrow().as_ref().cloned() else {
                    return false;
                };
                connection.select_with_hints(key, Vec::new()).is_ok()
            });
        }
        let trimmed = workspace_key.trim();
        if trimmed.is_empty() {
            return false;
        }
        let Some(core) = crate::core::client::ClientCore::current() else {
            return false;
        };
        handle_workspace_switch(&core.link, trimmed)
    }

    /// Registers a project directory on the selected (or currently active) connected host.
    pub fn add_project(path: String, host_key: Option<String>) -> bool {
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

    /// Creates a new folder on the selected (or currently active) connected host and registers it as a project.
    pub async fn create_project_folder(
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
        let created = nsh_core::element::blocking(move || {
            receiver.recv_timeout(Duration::from_secs(15)).ok()
        })
        .await
        .ok()
        .flatten()?
        .ok()?;
        let root = std::path::PathBuf::from(created.display_path.clone());
        let added = connection.add_project(root, request, service).ok()?;
        connection.wake_worker();
        let ok = nsh_core::element::blocking(move || {
            added
                .recv_timeout(Duration::from_secs(5))
                .ok()
                .and_then(Result::ok)
                .is_some()
        })
        .await
        .unwrap_or(false);
        ok.then_some(created.display_path)
    }

    /// Clones a Git repository onto the selected (or currently active) connected host and registers it as a project.
    pub async fn clone_project_repository(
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
        let cloned = nsh_core::element::blocking(move || {
            receiver.recv_timeout(Duration::from_secs(120)).ok()
        })
        .await
        .ok()
        .flatten()?
        .ok()?;
        let root = std::path::PathBuf::from(cloned.display_path.clone());
        let added = connection.add_project(root, request, service).ok()?;
        connection.wake_worker();
        let ok = nsh_core::element::blocking(move || {
            added
                .recv_timeout(Duration::from_secs(5))
                .ok()
                .and_then(Result::ok)
                .is_some()
        })
        .await
        .unwrap_or(false);
        ok.then_some(cloned.display_path)
    }

    /// Lists candidate project directories on the selected (or currently active) connected host.
    pub async fn browse_host_directories(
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
        let reply = nsh_core::element::blocking(move || {
            receiver.recv_timeout(Duration::from_secs(10)).ok()
        })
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

    /// Opens a native folder picker on desktop hosts and returns the chosen path.
    pub async fn pick_local_folder(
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

    /// Reveals an absolute path in the system file manager.
    pub fn reveal_in_finder(path: String) -> bool {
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

    /// Validates and starts a project rename through the shared workspace handle.
    pub fn rename_project(project_id: String, name: String) -> bool {
        let Some((host_key, project)) = project_host_and_id(&project_id) else {
            return false;
        };
        if validate_registry_name(&name).is_err() {
            return false;
        }
        let Some((_connection, handle, snapshot, service, request, version)) =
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
        handle.rename_project(capture, name).is_ok()
    }

    /// Validates and starts a workspace rename through the shared workspace handle.
    pub fn rename_workspace(workspace_key: String, name: String) -> bool {
        let Ok(key) = serde_json::from_str::<WorkspaceKey>(&workspace_key) else {
            return false;
        };
        let Some((_connection, handle, snapshot, service, request, _version)) =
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
        handle.rename_workspace(capture, name).is_ok()
    }

    /// Archives or restores one workspace across any connected host using the
    /// owning daemon's captured registry version.
    pub fn archive_workspace(workspace_key: String, archived: bool) -> bool {
        let Ok(key) = serde_json::from_str::<WorkspaceKey>(&workspace_key) else {
            return false;
        };
        let Some(connection) = ACTIVE_CONNECTION.with(|slot| slot.borrow().as_ref().cloned())
        else {
            return false;
        };
        let Some(snapshot) = LATEST_SNAPSHOT.with(|slot| slot.borrow().clone()) else {
            return false;
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return false;
        };
        if !archived {
            let projection = ArchiveProjection::from_snapshot(&snapshot, "");
            if let Some(entry) = projection
                .entries
                .into_iter()
                .find(|entry| entry.key == key)
            {
                return handle
                    .workspace_archive(
                        entry.request,
                        entry.service,
                        Some((entry.key, entry.version, false)),
                    )
                    .is_ok();
            }
        }
        if let Some(daemon) = snapshot.daemons.iter().find(|d| {
            d.connected
                && (d.service.as_ref().is_some_and(|s| s.backend == key.backend)
                    || d.verified_backend.as_ref() == Some(&key.backend))
        }) && let (Some(service), Some(version)) =
            (daemon.service.clone(), daemon.registry_version.clone())
        {
            return handle
                .workspace_archive(snapshot.request, service, Some((key, version, archived)))
                .is_ok();
        }
        let Some((_connection, handle, snapshot, service, request)) = active_registry_scope()
        else {
            return false;
        };
        let Some(version) = snapshot.registry_version.clone() else {
            return false;
        };
        handle
            .workspace_archive(request, service, Some((key, version, archived)))
            .is_ok()
    }

    /// Requests a multi-host archive registry refresh using `snapshot.archive_scope()`.
    pub fn refresh_archives() -> bool {
        let Some(connection) = ACTIVE_CONNECTION.with(|slot| slot.borrow().as_ref().cloned())
        else {
            return false;
        };
        let Some(snapshot) = LATEST_SNAPSHOT.with(|slot| slot.borrow().clone()) else {
            return false;
        };
        let Some(handle) = connection.feature::<WorkspaceHandle>() else {
            return false;
        };
        if let Some((request, service)) = snapshot.archive_scope() {
            return handle.workspace_archive(request, service, None).is_ok();
        }
        let Some((_connection, handle, _snapshot, service, request)) = active_registry_scope()
        else {
            return false;
        };
        handle.workspace_archive(request, service, None).is_ok()
    }

    /// Queues creation of a workspace in a registered project and awaits provisioning.
    pub async fn create_workspace(
        project_id: String,
        title: String,
        worktree_base: Option<String>,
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
        let Ok(receipt) = handle.create_workspace(
            request,
            service.clone(),
            project.clone(),
            title,
            worktree_base,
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
        let Ok(select_request) =
            connection.select_provisioned(key.clone(), request, service, parent)
        else {
            return false;
        };
        connection.wake_worker();
        if let Some(core) = crate::core::client::ClientCore::current() {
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

    /// Queues project removal after the UI confirmation dialog.
    pub fn remove_project(project_id: String) -> bool {
        let Some((host_key, project)) = project_host_and_id(&project_id) else {
            return false;
        };
        let Some((_connection, handle, _snapshot, service, request, Some(version))) =
            registry_scope_for_host(host_key)
        else {
            return false;
        };
        handle
            .remove_project(RemoveProject {
                request,
                service,
                project,
                version,
            })
            .is_ok()
    }

    /// Requests an immediate reconnect of the primary daemon and probes offline secondary daemons.
    pub fn refresh_workspaces() -> bool {
        ACTIVE_CONNECTION.with(|slot| {
            let Some(connection) = slot.borrow().as_ref().cloned() else {
                return false;
            };
            let reconnected = connection.reconnect().is_ok();
            connection.probe_offline_daemons();
            reconnected
        })
    }

    /// Copies `text` to the system clipboard.
    pub fn copy_text(text: String, cx: &mut ModuleCx) {
        drop(cx.set_clipboard_text(text));
    }
}

pub(in crate::bridge) fn sync_workspace_snapshot_for_statuses(
    core: &crate::core::client::ClientCore,
    statuses: WorkspaceStatusRollup,
) {
    let Some(snapshot) = LATEST_SNAPSHOT.with(|slot| slot.borrow().clone()) else {
        return;
    };
    let vcs_summaries = current_vcs_summaries(core, &snapshot);
    let statuses_changed = LAST_WORKSPACE_STATUSES.with(|slot| {
        let prev = slot.borrow();
        prev.as_ref() != Some(&statuses)
    });
    let vcs_changed = LAST_VCS_SUMMARIES.with(|slot| {
        let prev = slot.borrow();
        prev.as_ref() != Some(&vcs_summaries)
    });
    if !statuses_changed && !vcs_changed {
        return;
    }
    LAST_WORKSPACE_STATUSES.with(|slot| *slot.borrow_mut() = Some(statuses.clone()));
    LAST_VCS_SUMMARIES.with(|slot| *slot.borrow_mut() = Some(vcs_summaries.clone()));
    let next = project_snapshot_with_statuses_and_vcs(&snapshot, statuses, &vcs_summaries);
    let state = global::<WorkspaceBridgeSnapshot>();
    let differs = state.with_untracked(|current| current != &next);
    if differs {
        let _ = state.try_set(next);
    }
}

/// Refreshes `WorkspaceBridgeSnapshot` on the live surface pump whenever the
/// shared `FrameState::workspace_statuses()` rollup changes (for example after
/// tab read decay or background plugin ledger updates) even without a new daemon
/// snapshot.
#[allow(dead_code)]
pub(in crate::bridge) fn sync_workspace_snapshot_for_core(core: &crate::core::client::ClientCore) {
    let statuses = core.surface.workspace_statuses();
    sync_workspace_snapshot_for_statuses(core, statuses);
}

/// Resolves the live acquired `RemoteWorkspace` for `workspace_key` (or the
/// currently selected workspace when omitted). Must be called synchronously
/// before any `.await` because `ACTIVE_CONNECTION` is thread-local.
/// Resolves the live acquired workspace as a plugin-agnostic `WorkspaceAccess` handle.
/// Must be called synchronously before any `.await` because `ACTIVE_CONNECTION` is thread-local.
pub(in crate::bridge) fn resolve_workspace_access(
    workspace_key: Option<&str>,
) -> Result<Arc<dyn morino_ui_core::runtime::scope::WorkspaceAccess>, String> {
    resolve_workspace(workspace_key).map(|workspace| {
        let access: Arc<dyn morino_ui_core::runtime::scope::WorkspaceAccess> = workspace;
        access
    })
}

pub(in crate::bridge) fn resolve_workspace(
    workspace_key: Option<&str>,
) -> Result<Arc<crate::ipc::backend::RemoteWorkspace>, String> {
    let raw_key = match workspace_key.filter(|k| !k.trim().is_empty()) {
        Some(key) => key.to_owned(),
        None => global::<WorkspaceBridgeSnapshot>()
            .get_untracked()
            .selected_workspace_key
            .ok_or_else(|| "No workspace selected".to_owned())?,
    };
    let key: WorkspaceKey = serde_json::from_str(&raw_key)
        .map_err(|error| format!("Invalid workspace key: {error}"))?;
    let connection = ACTIVE_CONNECTION
        .with(|slot| slot.borrow().as_ref().cloned())
        .ok_or_else(|| "Daemon connection not active".to_owned())?;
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
    let connection = ACTIVE_CONNECTION.with(|slot| slot.borrow().as_ref().cloned())?;
    let snapshot = LATEST_SNAPSHOT.with(|slot| slot.borrow().clone())?;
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
    let connection = ACTIVE_CONNECTION.with(|slot| slot.borrow().as_ref().cloned())?;
    let snapshot = LATEST_SNAPSHOT.with(|slot| slot.borrow().clone())?;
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
    let connection = ACTIVE_CONNECTION.with(|slot| slot.borrow().as_ref().cloned())?;
    let snapshot = LATEST_SNAPSHOT.with(|slot| slot.borrow().clone())?;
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

pub(super) fn project_path_from_id(id: &str) -> Option<ProjectId> {
    project_host_and_id(id).map(|(_, project)| project)
}

fn handle_workspace_switch(link: &crate::core::client::ClientLink, path: &str) -> bool {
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
