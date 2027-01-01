use std::{collections::HashMap, sync::Arc, time::Duration};

use morino_api::WorkspaceKey;
use morino_domain::workspace::ProjectId;
use morino_ui_surface::plugin::WorkspaceVcsSummary;
use morino_ui_workspace::snapshot::LOCAL_DAEMON_ROW;

use super::*;

#[test]
fn runtime_info_reports_tsx_enabled_without_executable_sniffing() {
    assert!(MorinoRuntime::info().tsx_enabled);
}

#[test]
fn select_workspace_rejects_empty_and_unknown_paths() {
    assert!(!MorinoRuntime::select_workspace(String::new()));
    assert!(!MorinoRuntime::select_workspace("   ".to_owned()));
    assert!(!MorinoRuntime::select_workspace(
        "/nonexistent/morino/worktree".to_owned()
    ));
}

#[test]
fn project_snapshot_with_statuses_clears_stale_active_error_and_projects_archive() {
    use morino_api::{
        BackendId, ServiceId,
        observe::summary::{Activity, WorkspaceActivity},
        snapshots::RegistryVersion,
    };
    use morino_domain::workspace::{WorkspaceDefinition, WorkspaceId};
    use morino_ui_kit::style::StatusLight;
    use morino_ui_workspace::snapshot::{
        DaemonEndpointSummary, DaemonRow, HostArchive, MemberFeedState, ProjectRow, WorkspaceRow,
    };
    use std::path::Path;

    let backend = BackendId::parse("local").unwrap();
    let service = ServiceId {
        backend: backend.clone(),
        epoch: 1,
    };
    let project_id = ProjectId::from_persisted_path(Path::new("/tmp/p")).unwrap();
    let ws_active = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::parse("ws-active").unwrap(),
    };
    let ws_running = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::parse("ws-running").unwrap(),
    };
    let ws_bg = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::parse("ws-bg").unwrap(),
    };
    let ws_arch = WorkspaceId::parse("ws-arch").unwrap();

    let mut snap = Snapshot::connecting(7);
    snap.connected = true;
    snap.registry_service = Some(service.clone());
    snap.daemons = vec![DaemonRow {
        key: LOCAL_DAEMON_ROW.to_owned(),
        id: None,
        label: "This Mac".to_owned(),
        primary: true,
        connected: true,
        connecting: false,
        connect_supported: false,
        service: Some(service.clone()),
        verified_backend: Some(backend.clone()),
        registry_version: Some(RegistryVersion {
            generation: "1".into(),
            revision: 1,
        }),
        hostname: Some("mini-mac".to_owned()),
        endpoint: DaemonEndpointSummary::Unix {
            socket: "/tmp/d.sock".into(),
        },
        error: None,
        color: None,
        app_version: None,
        install_mode: None,
        can_upgrade: false,
        update_channel: None,
        upstream_auth_endpoint_id: None,
        upstream_auth_label: None,
        upstream_auth_url: None,
        member_feed: MemberFeedState::Live,
        link_health: None,
        can_manage_host: true,
        can_manage_pairing: true,
        reconnect: Default::default(),
        projects: vec![ProjectRow {
            id: project_id.clone(),
            title: "Alpha".to_owned(),
            archived: false,
            version: None,
        }],
        workspaces: vec![
            WorkspaceRow {
                key: ws_active.clone(),
                title: "Active".to_owned(),
                project: "Alpha".to_owned(),
                project_id: project_id.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: ws_running.clone(),
                title: "Running".to_owned(),
                project: "Alpha".to_owned(),
                project_id: project_id.clone(),
                checkout: None,
                naming: None,
            },
            WorkspaceRow {
                key: ws_bg.clone(),
                title: "Bg".to_owned(),
                project: "Alpha".to_owned(),
                project_id: project_id.clone(),
                checkout: None,
                naming: None,
            },
        ],
    }];
    snap.member_activity = Arc::new(HashMap::from([
        (
            ws_active.clone(),
            WorkspaceActivity {
                activity: Activity::Error,
                running: 0,
            },
        ),
        (
            ws_running.clone(),
            WorkspaceActivity {
                activity: Activity::Active,
                running: 1,
            },
        ),
    ]));
    snap.archive.scope = Some((7, service.clone()));
    snap.archive.hosts = vec![HostArchive {
        service,
        version: RegistryVersion {
            generation: "1".into(),
            revision: 2,
        },
        rows: vec![WorkspaceDefinition {
            id: ws_arch,
            project_id,
            name: "Old Work".to_owned(),
            checkout: None,
            session_ids: Vec::new(),
        }],
    }];

    let projected = project_snapshot_with_statuses_and_vcs(
        &snap,
        WorkspaceStatusRollup {
            active: Some((ws_active.clone(), StatusLight::Normal)),
            background: HashMap::from([(ws_bg.clone(), StatusLight::Done)]),
        },
        &HashMap::new(),
    );
    let light_for = |title: &str| {
        projected
            .workspaces
            .iter()
            .find(|w| w.title == title)
            .map(|w| w.status_light.as_str())
            .unwrap()
    };
    assert_eq!(light_for("Active"), "normal");
    assert_eq!(light_for("Running"), "running");
    assert_eq!(light_for("Bg"), "done");
    assert!(!projected.archive_loading);
    assert_eq!(projected.archive_chips.len(), 1);
    assert_eq!(projected.archive_entries.len(), 1);
    assert_eq!(projected.archive_entries[0].name, "Old Work");
    assert_eq!(projected.archive_entries[0].project, "Alpha");
    assert_eq!(
        projected
            .workspaces
            .iter()
            .find(|ws| ws.title == "Active")
            .and_then(|ws| ws.host_label.as_deref()),
        Some("mini-mac"),
        "workspace host_label should prefer the real hostname over the generic label"
    );
}

#[test]
fn project_host_and_id_parses_primary_remote_and_bare_ids() {
    let (host, project) = project_host_and_id(":primary::/repo/app").unwrap();
    assert_eq!(host, Some(":primary"));
    assert_eq!(project.as_path(), std::path::Path::new("/repo/app"));

    let (host, project) = project_host_and_id("fedora-texas::/home/u/repo").unwrap();
    assert_eq!(host, Some("fedora-texas"));
    assert_eq!(project.as_path(), std::path::Path::new("/home/u/repo"));

    let (host, project) = project_host_and_id("/bare/repo").unwrap();
    assert_eq!(host, None);
    assert_eq!(project.as_path(), std::path::Path::new("/bare/repo"));
}

#[test]
fn add_project_returns_false_without_active_connection() {
    assert!(!MorinoRuntime::add_project("/tmp/example".to_owned(), None));
    assert!(!MorinoRuntime::add_project(
        "/tmp/example".to_owned(),
        Some("remote-1".to_owned()),
    ));
}

#[test]
fn browse_error_json_encodes_ok_false_and_empty_entries() {
    let encoded = browse_error_json("Not connected");
    let value: serde_json::Value = serde_json::from_str(&encoded).unwrap();
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"], "Not connected");
    assert_eq!(value["entries"], serde_json::json!([]));
}

#[test]
fn host_summary_projects_latency_ms_only_when_connected() {
    use morino_ui_core::ipc::outbound::{LinkHealth, LinkHealthSnapshot};
    use morino_ui_workspace::snapshot::{DaemonEndpointSummary, DaemonRow, MemberFeedState};

    let make_row = |connected: bool, rtt: Option<Duration>| DaemonRow {
        key: LOCAL_DAEMON_ROW.to_owned(),
        id: None,
        label: "Local".to_owned(),
        primary: true,
        connected,
        connecting: false,
        connect_supported: false,
        service: None,
        verified_backend: None,
        registry_version: None,
        hostname: None,
        endpoint: DaemonEndpointSummary::Unix {
            socket: "/tmp/d.sock".into(),
        },
        error: None,
        color: None,
        app_version: None,
        install_mode: None,
        can_upgrade: false,
        update_channel: None,
        upstream_auth_endpoint_id: None,
        upstream_auth_label: None,
        upstream_auth_url: None,
        member_feed: MemberFeedState::Live,
        link_health: Some(LinkHealthSnapshot {
            health: LinkHealth::Responsive,
            consecutive_misses: 0,
            last_round_trip: rtt,
            wake_probe_active: false,
            wake_verified_seq: 0,
        }),
        can_manage_host: true,
        can_manage_pairing: true,
        reconnect: Default::default(),
        projects: Vec::new(),
        workspaces: Vec::new(),
    };
    let snap = Snapshot::connecting(1);

    assert_eq!(
        host_summary(&make_row(true, Some(Duration::from_micros(400))), &snap, 0).latency_ms,
        Some(0)
    );
    assert_eq!(
        host_summary(&make_row(true, Some(Duration::from_millis(42))), &snap, 0).latency_ms,
        Some(42)
    );
    assert_eq!(
        host_summary(&make_row(true, None), &snap, 0).latency_ms,
        None
    );
    assert_eq!(
        host_summary(&make_row(false, Some(Duration::from_millis(42))), &snap, 0).latency_ms,
        None
    );
}

#[test]
fn host_endpoint_projects_paired_tls_without_relay_sentinel() {
    use morino_ui_workspace::snapshot::{DaemonEndpointSummary, DaemonRow, MemberFeedState};

    let make_row = |host: &str| DaemonRow {
        key: "pair-1".to_owned(),
        id: None,
        label: "Remote".to_owned(),
        primary: false,
        connected: true,
        connecting: false,
        connect_supported: true,
        service: None,
        verified_backend: None,
        registry_version: None,
        hostname: None,
        endpoint: DaemonEndpointSummary::PairedTls {
            host: host.to_owned(),
            port: 0,
            device_id: "dev-1".to_owned(),
        },
        error: None,
        color: Some("preset:blue".to_owned()),
        app_version: Some("0.2.3".to_owned()),
        install_mode: Some("standalone_supervised".to_owned()),
        can_upgrade: true,
        update_channel: Some("stable".to_owned()),
        upstream_auth_endpoint_id: None,
        upstream_auth_label: None,
        upstream_auth_url: None,
        member_feed: MemberFeedState::Live,
        link_health: None,
        can_manage_host: true,
        can_manage_pairing: true,
        reconnect: Default::default(),
        projects: Vec::new(),
        workspaces: Vec::new(),
    };
    let snap = Snapshot::connecting(1);
    let summary = host_summary(&make_row(""), &snap, 1);
    assert_eq!(summary.endpoint_kind, "pairedTls");
    assert_eq!(summary.endpoint_address, "");
    assert_eq!(summary.color.as_deref(), Some("preset:blue"));
    assert_eq!(summary.app_version.as_deref(), Some("0.2.3"));
    assert_eq!(summary.can_upgrade, Some(true));
}

#[test]
fn project_snapshot_uses_daemon_vcs_summaries_for_remote_paths() {
    use morino_api::{BackendId, ServiceId, snapshots::RegistryVersion};
    use morino_domain::workspace::WorkspaceId;
    use morino_ui_workspace::snapshot::{
        DaemonEndpointSummary, DaemonRow, MemberFeedState, ProjectRow, WorkspaceRow,
    };
    use std::path::{Path, PathBuf};

    let backend = BackendId::parse("remote").unwrap();
    let service = ServiceId {
        backend: backend.clone(),
        epoch: 1,
    };
    let project_id = ProjectId::from_persisted_path(Path::new("/nonexistent/remote/repo")).unwrap();
    let ws_key = WorkspaceKey {
        backend: backend.clone(),
        workspace: WorkspaceId::parse("ws-remote").unwrap(),
    };
    let mut snap = Snapshot::connecting(2);
    snap.connected = true;
    snap.registry_service = Some(service.clone());
    snap.daemons = vec![DaemonRow {
        key: "remote-1".to_owned(),
        id: None,
        label: "Remote".to_owned(),
        primary: true,
        connected: true,
        connecting: false,
        connect_supported: true,
        service: Some(service),
        verified_backend: Some(backend),
        registry_version: Some(RegistryVersion {
            generation: "1".into(),
            revision: 1,
        }),
        hostname: Some("mini-texas".to_owned()),
        endpoint: DaemonEndpointSummary::PairedTls {
            host: "127.0.0.1".to_owned(),
            port: 47879,
            device_id: "dev-1".to_owned(),
        },
        error: None,
        color: None,
        app_version: None,
        install_mode: None,
        can_upgrade: false,
        update_channel: None,
        upstream_auth_endpoint_id: None,
        upstream_auth_label: None,
        upstream_auth_url: None,
        member_feed: MemberFeedState::Live,
        link_health: None,
        can_manage_host: true,
        can_manage_pairing: true,
        reconnect: Default::default(),
        projects: vec![ProjectRow {
            id: project_id.clone(),
            title: "OneHOT".to_owned(),
            archived: false,
            version: None,
        }],
        workspaces: vec![WorkspaceRow {
            key: ws_key.clone(),
            title: "New workspace".to_owned(),
            project: "OneHOT".to_owned(),
            project_id,
            checkout: None,
            naming: None,
        }],
    }];
    let vcs_summaries = HashMap::from([(
        ws_key,
        WorkspaceVcsSummary {
            branch: Some("master".to_owned()),
            worktree: PathBuf::from("/nonexistent/remote/repo-wt"),
            linked_worktree: true,
        },
    )]);

    let projected = project_snapshot_with_statuses_and_vcs(
        &snap,
        WorkspaceStatusRollup::default(),
        &vcs_summaries,
    );
    let ws = projected
        .workspaces
        .iter()
        .find(|w| w.title == "New workspace")
        .expect("workspace row");
    assert_eq!(ws.branch.as_deref(), Some("master"));
    assert_eq!(ws.worktree.as_deref(), Some("/nonexistent/remote/repo-wt"));
    assert!(ws.linked_worktree);
}

#[test]
fn host_phase_label_isolates_observation_unavailable_and_exposes_backend_id() {
    use morino_api::{BackendId, ServiceId};
    use morino_domain::workspace::WorkspaceId;
    use morino_ui_workspace::snapshot::{
        DaemonEndpointSummary, DaemonRow, MemberFeedState, Status,
    };

    let local_backend = BackendId::parse("local-backend").unwrap();
    let remote_backend = BackendId::parse("remote-backend").unwrap();
    let offline_backend = BackendId::parse("offline-backend").unwrap();
    let mut snap = Snapshot::connecting(9);
    snap.connected = true;
    snap.status = Status::ObservationUnavailable;
    snap.selected = Some(WorkspaceKey {
        backend: local_backend.clone(),
        workspace: WorkspaceId::parse("ws-local").unwrap(),
    });
    let base = |key: &str, primary: bool, connected: bool| DaemonRow {
        key: key.to_owned(),
        id: None,
        label: key.to_owned(),
        primary,
        connected,
        connecting: false,
        connect_supported: true,
        service: None,
        verified_backend: None,
        registry_version: None,
        hostname: None,
        endpoint: DaemonEndpointSummary::Unix {
            socket: "/tmp/d.sock".into(),
        },
        error: None,
        color: None,
        app_version: None,
        install_mode: None,
        can_upgrade: false,
        update_channel: None,
        upstream_auth_endpoint_id: None,
        upstream_auth_label: None,
        upstream_auth_url: None,
        member_feed: MemberFeedState::Live,
        link_health: None,
        can_manage_host: true,
        can_manage_pairing: false,
        reconnect: Default::default(),
        projects: Vec::new(),
        workspaces: Vec::new(),
    };
    let mut local = base(LOCAL_DAEMON_ROW, true, true);
    local.service = Some(ServiceId {
        backend: local_backend.clone(),
        epoch: 1,
    });
    let mut remote = base("remote-online", false, true);
    remote.service = Some(ServiceId {
        backend: remote_backend.clone(),
        epoch: 1,
    });
    let mut offline = base("remote-offline", false, false);
    offline.verified_backend = Some(offline_backend.clone());
    snap.daemons = vec![local, remote, offline];

    let projected = project_snapshot_with_statuses_and_vcs(
        &snap,
        WorkspaceStatusRollup::default(),
        &HashMap::new(),
    );
    assert_eq!(projected.hosts[0].phase, "syncing");
    assert_eq!(
        projected.hosts[0].backend_id.as_deref(),
        Some("local-backend")
    );
    assert_eq!(projected.hosts[1].phase, "connected");
    assert_eq!(
        projected.hosts[1].backend_id.as_deref(),
        Some("remote-backend")
    );
    assert_eq!(projected.hosts[2].phase, "disconnected");
    assert_eq!(
        projected.hosts[2].backend_id.as_deref(),
        Some("offline-backend")
    );
}

#[test]
fn wait_for_rename_phase_handles_completed_failed_unknown_and_timeout() {
    use std::cell::Cell;

    use morino_ui_workspace::runtime::rename::Phase;

    assert!(actions::wait_for_rename_phase(
        || Phase::Completed,
        Duration::from_millis(50),
    ));

    let polls = Cell::new(0);
    assert!(actions::wait_for_rename_phase(
        || {
            let n = polls.get();
            polls.set(n + 1);
            if n < 2 {
                Phase::Pending
            } else {
                Phase::Completed
            }
        },
        Duration::from_millis(300),
    ));
    assert!(polls.get() >= 3);

    assert!(!actions::wait_for_rename_phase(
        || Phase::Failed("boom".into()),
        Duration::from_millis(50),
    ));
    assert!(!actions::wait_for_rename_phase(
        || Phase::Unknown("lost".into()),
        Duration::from_millis(50),
    ));
    assert!(!actions::wait_for_rename_phase(
        || Phase::Pending,
        Duration::from_millis(35),
    ));
}

#[test]
fn snapshot_accessors_work_outside_reactive_runtime() {
    use std::{cell::RefCell, rc::Rc};

    use morino_api::BackendId;
    use morino_domain::settings::locale::SupportedLocale;
    use morino_domain::workspace::WorkspaceId;
    use morino_i18n::I18n;
    use morino_plugin_sdk::RustPluginRegistry;
    use morino_ui_core::runtime::scope::SurfaceUpdates;
    use morino_ui_surface::{
        frame::{FrameServices, FrameState, WorkspaceFrame},
        plugin::{HostSnapshot, PluginRegistry},
    };

    use crate::core::{
        client::{BridgeState, ClientLink, HostUiSignals},
        surface::SurfaceCore,
    };

    struct ClearCurrentCore;
    impl Drop for ClearCurrentCore {
        fn drop(&mut self) {
            ClientCore::set_current_for_test(None);
        }
    }

    let runtime = nsh_core::element::Runtime::default();
    let _clear = ClearCurrentCore;
    let selected = WorkspaceKey {
        backend: BackendId::parse("local").unwrap(),
        workspace: WorkspaceId::parse("ws-outside").unwrap(),
    };
    let mut initial = Snapshot::connecting(42);
    initial.connected = true;
    initial.selected = Some(selected.clone());

    {
        let _entered = runtime.enter();
        let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
        let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
        let host_ui = HostUiSignals::new_headless();
        let mut snapshot = HostSnapshot::new(locale);
        snapshot.compact = host_ui.compact;
        snapshot.single_pane = host_ui.single_pane;
        snapshot.keyboard_visible = host_ui.keyboard_visible;
        snapshot.window_foreground = computed(move || host_ui.window_foreground.get());
        let frame = Rc::new(RefCell::new(WorkspaceFrame::new(FrameState::new(
            PluginRegistry::new(),
            snapshot,
            FrameServices::default(),
            [0.0; 4],
        ))));
        let core = Rc::new(ClientCore {
            link: ClientLink::new(signal(initial.clone()), initial, None),
            surface: Rc::new(SurfaceCore::new(frame, locale_cell.clone())),
            updates: Rc::new(SurfaceUpdates::default()),
            locale_cell,
            settings: None,
            updates_service: None,
            presentation: None,
            syntax: None,
            rust_plugins: RustPluginRegistry::default(),
            host_ui,
            drag: crate::platform::host::Drag::headless(),
            activity_mode: signal("foregroundActive".to_owned()),
            occlusion: RefCell::new(None),
            modal_lease: RefCell::new(None),
            startup_effects_installed: std::cell::Cell::new(false),
            _power_guard: RefCell::new(None),
            bridge: BridgeState::default(),
            headless: false,
        });
        core.bridge.workspace_loop_started.set(true);
        ClientCore::set_current_for_test(Some(core));
    }

    let snap = ClientCore::latest_snapshot().expect("latest snapshot outside reactive runtime");
    assert_eq!(snap.request, 42);
    assert_eq!(snap.selected.as_ref(), Some(&selected));
    assert_eq!(
        ClientCore::with_latest_snapshot(|s| s.map(|s| s.request)),
        Some(42)
    );
    assert!(!MorinoRuntime::refresh_archives());
    assert!(!MorinoRuntime::refresh_workspaces());
    assert_eq!(
        scope::resolve_workspace(None).err().as_deref(),
        Some("Daemon connection not active")
    );
}
