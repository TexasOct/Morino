//! Runtime and workspace snapshot bridge exported as `MorinoRuntime`.

use std::rc::Rc;

use morino_ui_surface::frame::WorkspaceStatusRollup;
use morino_ui_workspace::snapshot::Snapshot;
use nsh_core::prelude::*;

use crate::{core::client::ClientCore, runtime::Connection};

mod actions;
mod projection;
mod scope;
#[cfg(test)]
mod tests;

pub(in crate::bridge) use projection::host_summary;
use projection::project_snapshot_with_statuses_and_vcs;
pub use projection::{HostSummary, RuntimeInfo, WorkspaceBridgeSnapshot};
#[cfg(test)]
use scope::{browse_error_json, project_host_and_id};
pub(in crate::bridge) use scope::{project_path_from_id, resolve_workspace_access};

pub(super) fn active_connection() -> Option<Rc<Connection>> {
    ClientCore::active_connection()
}

pub(super) fn latest_snapshot() -> Option<Snapshot> {
    ClientCore::latest_snapshot()
}

pub(super) fn with_latest_snapshot<R>(f: impl FnOnce(Option<&Snapshot>) -> R) -> R {
    ClientCore::with_latest_snapshot(f)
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
            data_dir: crate::core::process::client_directory()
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
        let core = ClientCore::ensure_for_tsx();
        if core.bridge.workspace_loop_started.replace(true) {
            let snapshot = core.link.model.with_untracked(|m| m.clone());
            let statuses = core.surface.workspace_statuses();
            let vcs_summaries = untracked(|| scope::current_vcs_summaries(&core, &snapshot));
            *core.bridge.last_workspace_statuses.borrow_mut() = Some(statuses.clone());
            *core.bridge.last_vcs_summaries.borrow_mut() = Some(vcs_summaries.clone());
            state.set(project_snapshot_with_statuses_and_vcs(
                &snapshot,
                statuses,
                &vcs_summaries,
            ));
            return state;
        }
        let initial = core.link.model.with_untracked(|m| m.clone());
        let statuses = core.surface.workspace_statuses();
        let vcs_summaries = untracked(|| scope::current_vcs_summaries(&core, &initial));
        *core.bridge.last_workspace_statuses.borrow_mut() = Some(statuses.clone());
        *core.bridge.last_vcs_summaries.borrow_mut() = Some(vcs_summaries.clone());
        state.set(project_snapshot_with_statuses_and_vcs(
            &initial,
            statuses,
            &vcs_summaries,
        ));
        let effect_core = core.clone();
        effect(move || {
            let snapshot = effect_core.link.model.with(|model| model.clone());
            let statuses = effect_core.surface.workspace_statuses();
            let vcs_summaries = scope::current_vcs_summaries(&effect_core, &snapshot);
            *effect_core.bridge.last_workspace_statuses.borrow_mut() = Some(statuses.clone());
            *effect_core.bridge.last_vcs_summaries.borrow_mut() = Some(vcs_summaries.clone());
            let next = project_snapshot_with_statuses_and_vcs(&snapshot, statuses, &vcs_summaries);
            spawn(async move {
                let _ = state.try_set(next);
            });
        });
        let cleanup_core = core;
        cleanup(move || {
            *cleanup_core.bridge.last_workspace_statuses.borrow_mut() = None;
            *cleanup_core.bridge.last_vcs_summaries.borrow_mut() = None;
            cleanup_core.bridge.workspace_loop_started.set(false);
        });
        state
    }

    /// Selects a workspace by its serialized `WorkspaceKey` string or opens
    /// a workspace checkout path (for example from Git worktree actions).
    pub fn select_workspace(workspace_key: String) -> bool {
        actions::select_workspace(workspace_key)
    }

    /// Registers a project directory on the selected (or currently active) connected host.
    pub fn add_project(path: String, host_key: Option<String>) -> bool {
        actions::add_project(path, host_key)
    }

    /// Creates a new folder on the selected (or currently active) connected host and registers it as a project.
    pub async fn create_project_folder(
        parent: String,
        name: String,
        host_key: Option<String>,
    ) -> Option<String> {
        actions::create_project_folder(parent, name, host_key).await
    }

    /// Clones a Git repository onto the selected (or currently active) connected host and registers it as a project.
    pub async fn clone_project_repository(
        url: String,
        parent: String,
        folder_name: Option<String>,
        host_key: Option<String>,
    ) -> Option<String> {
        actions::clone_project_repository(url, parent, folder_name, host_key).await
    }

    /// Lists candidate project directories on the selected (or currently active) connected host.
    pub async fn browse_host_directories(
        query: String,
        limit: Option<u32>,
        host_key: Option<String>,
    ) -> String {
        actions::browse_host_directories(query, limit, host_key).await
    }

    /// Opens a native folder picker on desktop hosts and returns the chosen path.
    pub async fn pick_local_folder(
        title: Option<String>,
        button_label: Option<String>,
    ) -> Option<String> {
        actions::pick_local_folder(title, button_label).await
    }

    /// Reveals an absolute path in the system file manager.
    pub fn reveal_in_finder(path: String) -> bool {
        actions::reveal_in_finder(path)
    }

    /// Validates and runs a project rename through the shared workspace handle,
    /// awaiting the ticket outcome instead of succeeding on enqueue.
    pub async fn rename_project(project_id: String, name: String) -> bool {
        actions::rename_project(project_id, name).await
    }

    /// Validates and runs a workspace rename through the shared workspace handle,
    /// awaiting the ticket outcome instead of succeeding on enqueue.
    pub async fn rename_workspace(workspace_key: String, name: String) -> bool {
        actions::rename_workspace(workspace_key, name).await
    }

    /// Archives or restores one workspace across any connected host using the
    /// owning daemon's captured registry version.
    pub async fn archive_workspace(workspace_key: String, archived: bool) -> bool {
        actions::archive_workspace(workspace_key, archived).await
    }

    /// Returns the error detail from the most recent archive or restore failure.
    pub fn last_archive_error() -> Option<String> {
        actions::last_archive_error()
    }

    /// Requests a multi-host archive registry refresh using `snapshot.archive_scope()`.
    pub fn refresh_archives() -> bool {
        actions::refresh_archives()
    }

    /// Queues creation of a workspace in a registered project and awaits provisioning.
    pub async fn create_workspace(
        project_id: String,
        title: String,
        worktree_base: Option<String>,
        placeholder_name: Option<bool>,
    ) -> bool {
        actions::create_workspace(project_id, title, worktree_base, placeholder_name).await
    }

    /// Queues project removal after the UI confirmation dialog.
    pub fn remove_project(project_id: String) -> bool {
        actions::remove_project(project_id)
    }

    /// Requests an immediate reconnect of the primary daemon and probes offline secondary daemons.
    pub fn refresh_workspaces() -> bool {
        actions::refresh_workspaces()
    }

    /// Copies `text` to the system clipboard.
    pub fn copy_text(text: String, cx: &mut ModuleCx) {
        drop(cx.set_clipboard_text(text));
    }
}

pub(in crate::bridge) fn sync_workspace_snapshot_for_statuses(
    core: &ClientCore,
    statuses: WorkspaceStatusRollup,
) {
    if !core.bridge.workspace_loop_started.get() {
        return;
    }
    let snapshot = core.link.model.with_untracked(|m| m.clone());
    let vcs_summaries = scope::current_vcs_summaries(core, &snapshot);
    let statuses_changed = core.bridge.last_workspace_statuses.borrow().as_ref() != Some(&statuses);
    let vcs_changed = core.bridge.last_vcs_summaries.borrow().as_ref() != Some(&vcs_summaries);
    if !statuses_changed && !vcs_changed {
        return;
    }
    *core.bridge.last_workspace_statuses.borrow_mut() = Some(statuses.clone());
    *core.bridge.last_vcs_summaries.borrow_mut() = Some(vcs_summaries.clone());
    let next = project_snapshot_with_statuses_and_vcs(&snapshot, statuses, &vcs_summaries);
    let state = global::<WorkspaceBridgeSnapshot>();
    let differs = state.with_untracked(|current| current != &next);
    if differs {
        let _ = state.try_set(next);
    }
}

/// Refreshes `WorkspaceBridgeSnapshot` on the live surface pump whenever the
/// shared `FrameState::workspace_statuses()` rollup changes even without a new
/// daemon snapshot.
#[allow(dead_code)]
pub(in crate::bridge) fn sync_workspace_snapshot_for_core(core: &ClientCore) {
    let statuses = core.surface.workspace_statuses();
    sync_workspace_snapshot_for_statuses(core, statuses);
}
