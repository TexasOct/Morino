//! Workspace/host bridge DTOs and snapshot projection helpers.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use morino_api::WorkspaceKey;
use morino_ui_kit::style::StatusLight;
use morino_ui_surface::{
    frame::{WorkspaceStatusRollup, activity::combine_status},
    plugin::WorkspaceVcsSummary,
};
use morino_ui_workspace::{
    archive::ArchiveProjection,
    hosts::{HostConnectionPhase, selected_link_phase},
    navigator::ActivityLevel,
    snapshot::{ATTACHED_DAEMON_ROW, LOCAL_DAEMON_ROW, Snapshot, Status},
};
use nsh_core::prelude::*;

thread_local! {
    static VCS_CACHE: std::cell::RefCell<VcsCache> = std::cell::RefCell::new(VcsCache::default());
}

#[derive(Default)]
struct VcsCache {
    entries: HashMap<String, VcsCacheEntry>,
}

struct VcsCacheEntry {
    root: String,
    checked_at: Instant,
    summary: Option<morino_ui_git::reader::WorkspaceGitSummary>,
}

fn vcs_summary_for(
    key_json: &str,
    root: &std::path::Path,
) -> Option<morino_ui_git::reader::WorkspaceGitSummary> {
    let root_string = root.to_string_lossy().into_owned();
    let now = Instant::now();
    let fresh = VCS_CACHE.with(|cache| {
        let cache = cache.borrow();
        cache
            .entries
            .get(key_json)
            .filter(|entry| {
                entry.root == root_string
                    && now.duration_since(entry.checked_at) < Duration::from_secs(10)
            })
            .map(|entry| entry.summary.clone())
    });
    if let Some(entry) = fresh {
        return entry;
    }
    let summary = if root.is_dir() {
        morino_ui_git::local_summary::probe_path(root)
    } else {
        None
    };
    VCS_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.entries.insert(
            key_json.to_owned(),
            VcsCacheEntry {
                root: root_string,
                checked_at: now,
                summary: summary.clone(),
            },
        );
        if cache.entries.len() > 64 {
            cache
                .entries
                .retain(|_, entry| now.duration_since(entry.checked_at) < Duration::from_secs(300));
        }
        while cache.entries.len() > 64 {
            let Some(oldest) = cache
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.checked_at)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            cache.entries.remove(&oldest);
        }
    });
    summary
}

/// Static runtime metadata reported to the TSX shell.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct RuntimeInfo {
    /// Client package version string.
    pub version: String,
    /// Active desktop or mobile host name (`appkit`, `gpui`, or `ios`).
    pub host: String,
    /// Current operating system label.
    pub platform: String,
    /// Absolute path to Morino's client state directory.
    pub data_dir: String,
    /// Whether this binary was built with the opt-in `tsx` feature.
    pub tsx_enabled: bool,
}

pub use morino_plugin_sdk::contracts::{HostSummary, ProjectSummary, WorkspaceSummary};

/// One host chip projected for the Archive modal filter bar.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct ArchiveHostChipSummary {
    /// Stable host palette index.
    pub idx: u32,
    /// Host row key.
    pub key: String,
    /// Display name shown on the chip.
    pub name: String,
    /// Whether the host is currently online.
    pub online: bool,
}

/// One archived workspace entry projected from Rust `ArchiveProjection`.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct ArchivedEntrySummary {
    /// Serialized `WorkspaceKey`.
    pub key: String,
    /// Workspace display name.
    pub name: String,
    /// Parent project display name.
    pub project: String,
    /// Owning host palette index.
    pub host_idx: u32,
    /// Owning host row key.
    pub host_key: String,
    /// Owning host display name.
    pub host_name: String,
    /// Whether the owning host is currently online.
    pub host_online: bool,
}

/// Reactive snapshot of the daemon connection and workspace registry.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct WorkspaceBridgeSnapshot {
    /// Whether the selected daemon link is connected.
    pub connected: bool,
    /// Normalized link phase (`connected`, `syncing`, `connecting`, `reconnecting`, `disconnected`, `unsupported`).
    pub link_phase: String,
    /// Human-readable workspace status code.
    pub status: String,
    /// Optional server hostname reported by the primary daemon handshake.
    pub server_hostname: Option<String>,
    /// Serialized `WorkspaceKey` of the currently selected workspace, if any.
    pub selected_workspace_key: Option<String>,
    /// Optional connection or observation error text.
    pub error: Option<String>,
    /// Registered daemon hosts.
    pub hosts: Vec<HostSummary>,
    /// Active (non-archived) project groups across connected hosts.
    pub projects: Vec<ProjectSummary>,
    /// Active workspaces across connected hosts.
    pub workspaces: Vec<WorkspaceSummary>,
    /// Archived projects across hosts, for the shell Archives view.
    pub archived_projects: Vec<ProjectSummary>,
    /// Workspaces belonging to archived projects.
    pub archived_workspaces: Vec<WorkspaceSummary>,
    /// Whether the multi-host archive projection is still loading.
    pub archive_loading: bool,
    /// Optional archive query error reported by the daemon.
    pub archive_error: Option<String>,
    /// Multi-host filter chips computed by Rust `ArchiveProjection`.
    pub archive_chips: Vec<ArchiveHostChipSummary>,
    /// Archived workspace entries computed by Rust `ArchiveProjection`.
    pub archive_entries: Vec<ArchivedEntrySummary>,
    /// Monotonic counter bumped when a host broadcasts updated device routes.
    pub route_sync_seq: u64,
}

pub(super) fn link_phase_label(phase: HostConnectionPhase) -> &'static str {
    match phase {
        HostConnectionPhase::Connected => "connected",
        HostConnectionPhase::Syncing => "syncing",
        HostConnectionPhase::Connecting => "connecting",
        HostConnectionPhase::Reconnecting => "reconnecting",
        HostConnectionPhase::Disconnected => "disconnected",
        HostConnectionPhase::Unsupported => "unsupported",
    }
}

pub(super) fn status_label(status: &Status) -> String {
    match status {
        Status::Connecting => "connecting".to_owned(),
        Status::NoWorkspaces => "noWorkspaces".to_owned(),
        Status::SelectWorkspace => "selectWorkspace".to_owned(),
        Status::OpeningWorkspace => "openingWorkspace".to_owned(),
        Status::Observing => "observing".to_owned(),
        Status::ObservationUnavailable => "observationUnavailable".to_owned(),
        Status::ProjectAdded(name) => format!("projectAdded:{name}"),
    }
}

pub(super) fn activity_label(
    activity: Option<&morino_api::observe::summary::WorkspaceActivity>,
) -> &'static str {
    use morino_api::observe::summary::Activity;
    match activity.map(|entry| entry.activity) {
        Some(Activity::NeedsAttention) => "attention",
        Some(Activity::Active) => "active",
        Some(Activity::Error) => "error",
        Some(Activity::Completed) => "completed",
        Some(Activity::Idle | Activity::Unknown) | None => "idle",
    }
}

pub(super) fn host_phase_label(
    daemon: &morino_ui_workspace::snapshot::DaemonRow,
    snapshot: &Snapshot,
) -> String {
    let observation_unavailable = daemon.connected
        && (matches!(snapshot.status, Status::ObservationUnavailable)
            || (matches!(snapshot.status, Status::OpeningWorkspace)
                && snapshot.service.is_none()))
        && snapshot.selected.as_ref().is_some_and(|key| {
            daemon
                .service
                .as_ref()
                .is_some_and(|service| service.backend == key.backend)
                || daemon.verified_backend.as_ref() == Some(&key.backend)
        });
    let phase = morino_ui_workspace::hosts::host_connection_phase(daemon, observation_unavailable);
    match phase {
        morino_ui_workspace::hosts::HostConnectionPhase::Connected => "connected",
        morino_ui_workspace::hosts::HostConnectionPhase::Syncing => "syncing",
        morino_ui_workspace::hosts::HostConnectionPhase::Connecting => "connecting",
        morino_ui_workspace::hosts::HostConnectionPhase::Reconnecting => "reconnecting",
        morino_ui_workspace::hosts::HostConnectionPhase::Disconnected => "disconnected",
        morino_ui_workspace::hosts::HostConnectionPhase::Unsupported => "unsupported",
    }
    .to_owned()
}

pub(super) fn host_endpoint(daemon: &morino_ui_workspace::snapshot::DaemonRow) -> (String, String) {
    use morino_ui_workspace::snapshot::DaemonEndpointSummary;
    match &daemon.endpoint {
        DaemonEndpointSummary::Unix { socket } => {
            ("local".to_owned(), socket.display().to_string())
        }
        DaemonEndpointSummary::Remote { host, port } => {
            ("remote".to_owned(), format!("{host}:{port}"))
        }
        DaemonEndpointSummary::PairedTls { host, port, .. } => {
            if host.trim().is_empty() || *port == 0 {
                ("pairedTls".to_owned(), String::new())
            } else {
                ("pairedTls".to_owned(), format!("{host}:{port}"))
            }
        }
    }
}

fn display_host_label(daemon: &morino_ui_workspace::snapshot::DaemonRow) -> Option<String> {
    daemon
        .hostname
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| {
            let label = daemon.label.trim();
            (!label.is_empty()).then_some(label)
        })
        .map(str::to_owned)
}

pub(in crate::bridge) fn host_summary(
    daemon: &morino_ui_workspace::snapshot::DaemonRow,
    snapshot: &Snapshot,
    index: usize,
) -> HostSummary {
    let (endpoint_kind, endpoint_address) = host_endpoint(daemon);
    HostSummary {
        key: daemon.key.clone(),
        label: daemon.label.clone(),
        primary: daemon.primary,
        connected: daemon.connected,
        connecting: daemon.connecting,
        hostname: daemon.hostname.clone(),
        error: daemon.error.clone(),
        phase: host_phase_label(daemon, snapshot),
        endpoint_kind,
        endpoint_address,
        can_manage_host: daemon.can_manage_host,
        can_manage_pairing: daemon.can_manage_pairing,
        reconnect_active: daemon.reconnect.active,
        paired_device_count: 0,
        profile_id: daemon.id.as_ref().map(|id| id.as_str().to_owned()),
        host_index: index as u32,
        is_local: daemon.key == LOCAL_DAEMON_ROW,
        is_attached: daemon.key == ATTACHED_DAEMON_ROW,
        current_device_id: daemon.endpoint.paired_device_id().map(str::to_owned),
        can_edit_host_name: daemon.connected
            && daemon.can_manage_host
            && daemon.service.is_some()
            && daemon.registry_version.is_some(),
        activity_stale: (daemon.connected
            && daemon.member_feed == morino_ui_workspace::snapshot::MemberFeedState::Stale)
            .then_some(true),
        latency_ms: daemon
            .connected
            .then(|| {
                daemon
                    .link_health
                    .and_then(|health| health.last_round_trip)
                    .map(|rtt| rtt.as_millis().min(u32::MAX as u128) as u32)
            })
            .flatten(),
        color: daemon.color.clone(),
        app_version: daemon.app_version.clone(),
        install_mode: daemon.install_mode.clone(),
        can_upgrade: Some(daemon.can_upgrade),
        update_channel: daemon.update_channel.clone(),
        upstream_auth_endpoint_id: daemon.upstream_auth_endpoint_id.clone(),
        upstream_auth_label: daemon.upstream_auth_label.clone(),
        upstream_auth_url: daemon.upstream_auth_url.clone(),
        backend_id: daemon
            .service
            .as_ref()
            .map(|service| service.backend.as_str().to_owned())
            .or_else(|| {
                daemon
                    .verified_backend
                    .as_ref()
                    .map(|backend| backend.as_str().to_owned())
            }),
    }
}

fn status_light(level: ActivityLevel) -> StatusLight {
    match level {
        ActivityLevel::Error => StatusLight::Error,
        ActivityLevel::Running => StatusLight::Running,
        ActivityLevel::Done => StatusLight::Done,
        ActivityLevel::Normal => StatusLight::Normal,
    }
}

fn activity_level(status: StatusLight) -> ActivityLevel {
    match status {
        StatusLight::Error => ActivityLevel::Error,
        StatusLight::Running => ActivityLevel::Running,
        StatusLight::Done => ActivityLevel::Done,
        StatusLight::Normal => ActivityLevel::Normal,
    }
}

pub(super) fn resolve_workspace_statuses(
    model: &Snapshot,
    workspace_statuses: WorkspaceStatusRollup,
) -> HashMap<WorkspaceKey, ActivityLevel> {
    let mut status_overrides: HashMap<WorkspaceKey, ActivityLevel> = HashMap::new();
    let active_override = workspace_statuses.active;
    for (key, bg_status) in workspace_statuses.background {
        if bg_status == StatusLight::Normal {
            continue;
        }
        let merged = if active_override
            .as_ref()
            .is_some_and(|(active_ws, _)| active_ws == &key)
        {
            bg_status
        } else {
            let daemon_status = status_light(ActivityLevel::for_workspace(model, &key));
            combine_status(bg_status, daemon_status)
        };
        status_overrides.insert(key, activity_level(merged));
    }
    if let Some((active_ws, active_status)) = active_override {
        let mut merged = active_status;
        if let Some(&bg_status) = status_overrides.get(&active_ws) {
            merged = combine_status(merged, status_light(bg_status));
        }
        if ActivityLevel::for_workspace(model, &active_ws) == ActivityLevel::Running {
            merged = combine_status(merged, StatusLight::Running);
        }
        status_overrides.insert(active_ws, activity_level(merged));
    }
    status_overrides
}

pub(super) fn status_light_label(level: ActivityLevel) -> &'static str {
    match level {
        ActivityLevel::Normal => "normal",
        ActivityLevel::Running => "running",
        ActivityLevel::Done => "done",
        ActivityLevel::Error => "error",
    }
}

pub(super) fn project_snapshot_with_statuses_and_vcs(
    snapshot: &Snapshot,
    workspace_statuses: WorkspaceStatusRollup,
    vcs_summaries: &HashMap<WorkspaceKey, WorkspaceVcsSummary>,
) -> WorkspaceBridgeSnapshot {
    let status_overrides = resolve_workspace_statuses(snapshot, workspace_statuses);
    let selected_key = snapshot
        .selected
        .as_ref()
        .and_then(|key| serde_json::to_string(key).ok());
    let mut hosts = Vec::with_capacity(snapshot.daemons.len());
    let mut projects = Vec::new();
    let mut archived_projects = Vec::new();
    let mut workspaces = Vec::new();
    let mut archived_workspaces = Vec::new();

    for (index, daemon) in snapshot.daemons.iter().enumerate() {
        hosts.push(host_summary(daemon, snapshot, index));
        let archived_project_ids: Vec<_> = daemon
            .projects
            .iter()
            .filter(|project| project.archived)
            .map(|project| project.id.clone())
            .collect();
        for project in &daemon.projects {
            let composite_id = format!("{}::{}", daemon.key, project.id.as_path().display());
            let archived_workspace_count = daemon
                .workspaces
                .iter()
                .filter(|workspace| workspace.project_id == project.id)
                .count() as u32;
            let summary = ProjectSummary {
                id: composite_id,
                host_key: daemon.key.clone(),
                title: project.title.clone(),
                archived: project.archived,
                archived_workspace_count,
            };
            if project.archived {
                archived_projects.push(summary);
            } else {
                projects.push(summary);
            }
        }
        for workspace in &daemon.workspaces {
            let Ok(key_json) = serde_json::to_string(&workspace.key) else {
                continue;
            };
            let composite_project_id = format!(
                "{}::{}",
                daemon.key,
                workspace.project_id.as_path().display()
            );
            let activity = snapshot.member_activity.get(&workspace.key);
            let activity_name = activity_label(activity);
            let resolved_level = status_overrides
                .get(&workspace.key)
                .copied()
                .unwrap_or_else(|| ActivityLevel::for_workspace(snapshot, &workspace.key));
            let resolved_light = status_light_label(resolved_level);
            let archived = archived_project_ids.contains(&workspace.project_id);
            let (branch, worktree, linked_worktree) = match vcs_summaries.get(&workspace.key) {
                Some(summary) => (
                    summary.branch.clone(),
                    Some(summary.worktree.display().to_string()),
                    summary.linked_worktree,
                ),
                None => {
                    let vcs = vcs_summary_for(&key_json, workspace.root());
                    (
                        vcs.as_ref().and_then(|summary| summary.branch.clone()),
                        vcs.as_ref()
                            .map(|summary| summary.worktree.display().to_string()),
                        vcs.as_ref().is_some_and(|summary| summary.linked_worktree),
                    )
                }
            };
            let row = WorkspaceSummary {
                selected: selected_key.as_deref() == Some(key_json.as_str()),
                key: key_json,
                host_key: daemon.key.clone(),
                project_id: composite_project_id,
                title: workspace.title.clone(),
                project_title: workspace.project.clone(),
                root_path: workspace.root().display().to_string(),
                activity: activity_name.to_owned(),
                host_label: display_host_label(daemon),
                waiting: resolved_level == ActivityLevel::Running,
                unread: matches!(resolved_level, ActivityLevel::Done | ActivityLevel::Error),
                attention: activity_name == "attention" && resolved_level == ActivityLevel::Running,
                archived,
                branch,
                worktree,
                linked_worktree,
                status_light: resolved_light.to_owned(),
            };
            if archived {
                archived_workspaces.push(row.clone());
            } else {
                workspaces.push(row);
            }
        }
    }

    if snapshot.daemons.is_empty() && !snapshot.projects.is_empty() {
        for project in &snapshot.projects {
            let summary = ProjectSummary {
                id: format!(":primary::{}", project.id.as_path().display()),
                host_key: ":primary".to_owned(),
                title: project.title.clone(),
                archived: project.archived,
                archived_workspace_count: snapshot
                    .workspaces
                    .iter()
                    .filter(|workspace| workspace.project_id == project.id)
                    .count() as u32,
            };
            if project.archived {
                archived_projects.push(summary);
            } else {
                projects.push(summary);
            }
        }
        for workspace in &snapshot.workspaces {
            let Ok(key_json) = serde_json::to_string(&workspace.key) else {
                continue;
            };
            let activity = snapshot.member_activity.get(&workspace.key);
            let activity_name = activity_label(activity);
            let resolved_level = status_overrides
                .get(&workspace.key)
                .copied()
                .unwrap_or_else(|| ActivityLevel::for_workspace(snapshot, &workspace.key));
            let resolved_light = status_light_label(resolved_level);
            let archived = snapshot
                .projects
                .iter()
                .find(|project| project.id == workspace.project_id)
                .is_some_and(|project| project.archived);
            let (branch, worktree, linked_worktree) = match vcs_summaries.get(&workspace.key) {
                Some(summary) => (
                    summary.branch.clone(),
                    Some(summary.worktree.display().to_string()),
                    summary.linked_worktree,
                ),
                None => {
                    let vcs = vcs_summary_for(&key_json, workspace.root());
                    (
                        vcs.as_ref().and_then(|summary| summary.branch.clone()),
                        vcs.as_ref()
                            .map(|summary| summary.worktree.display().to_string()),
                        vcs.as_ref().is_some_and(|summary| summary.linked_worktree),
                    )
                }
            };
            let row = WorkspaceSummary {
                selected: selected_key.as_deref() == Some(key_json.as_str()),
                key: key_json,
                host_key: ":primary".to_owned(),
                project_id: format!(":primary::{}", workspace.project_id.as_path().display()),
                title: workspace.title.clone(),
                project_title: workspace.project.clone(),
                root_path: workspace.root().display().to_string(),
                activity: activity_name.to_owned(),
                host_label: snapshot
                    .server_hostname
                    .as_deref()
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned),
                waiting: resolved_level == ActivityLevel::Running,
                unread: matches!(resolved_level, ActivityLevel::Done | ActivityLevel::Error),
                attention: activity_name == "attention" && resolved_level == ActivityLevel::Running,
                archived,
                branch,
                worktree,
                linked_worktree,
                status_light: resolved_light.to_owned(),
            };
            if archived {
                archived_workspaces.push(row.clone());
            } else {
                workspaces.push(row);
            }
        }
    }

    let fallback_host = snapshot.server_hostname.as_deref().unwrap_or("Local");
    let archive = ArchiveProjection::from_snapshot(snapshot, fallback_host);
    let archive_chips = archive
        .chips
        .into_iter()
        .map(|chip| ArchiveHostChipSummary {
            idx: chip.idx as u32,
            key: chip.key,
            name: chip.name,
            online: chip.online,
        })
        .collect();
    let archive_entries = archive
        .entries
        .into_iter()
        .filter_map(|entry| {
            let key = serde_json::to_string(&entry.key).ok()?;
            Some(ArchivedEntrySummary {
                key,
                name: entry.name,
                project: entry.project,
                host_idx: entry.host_idx as u32,
                host_key: entry.host_key,
                host_name: entry.host_name,
                host_online: entry.host_online,
            })
        })
        .collect();

    WorkspaceBridgeSnapshot {
        connected: snapshot.connected,
        link_phase: link_phase_label(selected_link_phase(snapshot)).to_owned(),
        status: status_label(&snapshot.status),
        server_hostname: snapshot.server_hostname.clone(),
        selected_workspace_key: selected_key,
        error: snapshot.error.clone(),
        hosts,
        projects,
        workspaces,
        archived_projects,
        archived_workspaces,
        archive_loading: archive.loading,
        archive_error: archive.error,
        archive_chips,
        archive_entries,
        route_sync_seq: snapshot.route_sync_seq,
    }
}
