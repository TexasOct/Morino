use std::{
    path::Path,
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

use nsh_core::{element::Root, prelude::*};
use octarium_api::{BackendId, ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use octarium_domain::settings::locale::SupportedLocale;
use octarium_i18n::I18n;
use octarium_ui_kit::style::tokens;
use octarium_ui_settings::view::panel::SettingsPanel;
use octarium_ui_workspace::snapshot::{
    DaemonEndpointSummary, DaemonRow, LOCAL_DAEMON_ROW, MemberFeedState, ProjectRow, Snapshot,
    WorkspaceRow,
};

use crate::{
    daemon::{ProfileDraft, ProfileEdit, ProfileEndpoint, ProfileId, ProfileStore},
    nsh::{
        app::{Locale, surface_shell},
        app_host::{AppHost, ClientLink},
        harness::Harness,
        shell::{ShellState, notifications::WindowNotifications},
    },
    runtime::Connection,
};

thread_local! {
    static TEST_CONNECTION: std::cell::RefCell<Option<Rc<Connection>>> = const { std::cell::RefCell::new(None) };
}

fn test_copy() -> Locale {
    signal_with(
        Rc::new(std::cell::RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    )
    .read_only()
}

#[component]
fn OfflineShell() -> impl IntoElement {
    nsh_core::element::set_tokens(tokens());
    let copy = test_copy();
    let settings = SettingsPanel::new(Err("offline".into()));
    let state = ShellState::new(
        copy,
        WindowNotifications::new(),
        AppHost::new(settings),
        |_, _| {
            (
                ClientLink {
                    model: signal(Snapshot::connecting(1)),
                    connection: None,
                },
                None,
            )
        },
    );
    surface_shell(state, copy)
}

#[component]
fn ConnectedHostShell() -> impl IntoElement {
    nsh_core::element::set_tokens(tokens());
    let copy = test_copy();
    let settings = SettingsPanel::new(Err("offline".into()));
    let connection = TEST_CONNECTION.with(|slot| slot.borrow_mut().take().unwrap());
    let state = ShellState::new(
        copy,
        WindowNotifications::new(),
        AppHost::new(settings),
        |_, _| {
            let model = signal(Snapshot::connecting(1));
            let reader = connection.clone();
            set_interval(Duration::from_millis(16), move || {
                if let Some(next) = reader.take() {
                    model.set(next);
                }
            });
            (
                ClientLink {
                    model,
                    connection: Some(connection),
                },
                None,
            )
        },
    );
    surface_shell(state, copy)
}

fn wait_for(clock: &nsh_core::time::Clock, app: &mut Harness, ready: impl Fn(&Harness) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready(app) {
        assert!(
            Instant::now() < deadline,
            "host UI deadline; labels: {:?}",
            app.labels.keys().collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(5));
        clock.advance_to(clock.now() + Duration::from_millis(100));
        app.settle();
    }
}

#[test]
fn host_selector_opens_and_closes_on_escape() {
    let mut app = Harness::without_motion(&Root::new::<OfflineShell>(|| ()), 1180.0, 780.0);
    assert!(!app.labels.contains_key("All hosts"));
    app.press("Show hosts");
    assert!(app.labels.contains_key("All hosts"));
    assert!(app.labels.contains_key("Manage hosts"));
    app.escape();
    assert!(!app.labels.contains_key("All hosts"));
}

#[test]
fn host_manager_crud_preserves_local_and_persists_profiles() {
    let dir = tempfile::Builder::new()
        .prefix("hosts-ui-")
        .tempdir_in("/tmp")
        .unwrap();
    let storage = dir.path().join("client");
    let store = ProfileStore::new(storage.clone()).unwrap();
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: ProfileId::parse("editable-node").unwrap(),
                configuration: ProfileDraft::from_url("New node", "tcp://127.0.0.1:32123").unwrap(),
            },
        )
        .unwrap();
    let connection = Rc::new(
        Connection::start_isolated(dir.path().join("offline.sock"), storage).unwrap(),
    );
    TEST_CONNECTION.with(|slot| slot.replace(Some(connection.clone())));
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let mut app = Harness::new(&Root::new::<ConnectedHostShell>(|| ()), 1180.0, 780.0);
    let baseline_inputs = app.inputs.len();

    app.press("Show hosts");
    assert!(
        !app.texts.values().any(|t| t.contains("Disconnect ")),
        "host dropdown menu must not show a Disconnect action"
    );
    app.press("Manage hosts");
    assert!(app.has_test_id("host-manager"));
    assert!(app.has_test_id("host-manager-local"));
    wait_for(&clock, &mut app, |app| {
        app.has_test_id("host-profile-details")
    });
    assert!(!app.labels.contains_key("Add host"));
    assert!(!app.labels.contains_key("Remove host"));
    // Master–Detail opens with Local details already visible, without TLS toggle or copy.
    assert!(!app.labels.contains_key("Secure listener"));
    assert!(app.has_test_id("host-nav-projects"));
    assert_eq!(
        app.inputs.len(),
        baseline_inputs,
        "opening local details asks for no TLS configuration"
    );

    let details_node = app.ids["host-profile-details"];
    assert!(app.core.component_event(
        details_node,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    wait_for(&clock, &mut app, |app| app.labels.contains_key("Edit host"));

    let abs_bounds = |id: nsh_core::NodeId| {
        let frame = app.frames[&id];
        let mut x = frame.origin.x.0;
        let mut y = frame.origin.y.0;
        let mut cur = id;
        while let Some(&parent) = app.parents.get(&cur) {
            if let Some(pf) = app.frames.get(&parent) {
                x += pf.origin.x.0;
                y += pf.origin.y.0;
            }
            cur = parent;
        }
        (x, y, x + frame.size.width.0, y + frame.size.height.0)
    };
    let row_rect = abs_bounds(app.ids["host-profile-details"]);
    let menu_rect = abs_bounds(app.ids["host-profile-menu"]);
    assert!(
        menu_rect.2 > menu_rect.0 && menu_rect.3 > menu_rect.1,
        "host-profile-menu must have positive bounds: {menu_rect:?}"
    );
    assert!(
        menu_rect.0 >= row_rect.0
            && menu_rect.2 <= row_rect.2
            && menu_rect.1 >= row_rect.1
            && menu_rect.3 <= row_rect.3,
        "host-profile-menu {menu_rect:?} must sit inside selected row {row_rect:?}"
    );

    app.press("Edit host");
    app.change_text("Display name", "Renamed node");
    app.press("Save");
    wait_for(&clock, &mut app, |app| {
        app.inputs.len() == baseline_inputs && app.has_test_id("host-detail-more")
    });
    assert_eq!(
        store.load().unwrap().profiles[0].configuration.label,
        "Renamed node"
    );

    // Open the detail overflow menu (`⋯`) and remove the host.
    let more_id = app.ids["host-detail-more"];
    assert!(app.core.component_event(
        more_id,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    app.press("Remove host");
    assert!(app.has_test_id("host-form-confirm"));
    let confirm_id = app.ids["host-form-confirm"];
    assert!(app.core.component_event(
        confirm_id,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    wait_for(&clock, &mut app, |app| {
        !app.has_test_id("host-detail-more") && store.load().unwrap().profiles.is_empty()
    });
    assert!(app.has_test_id("host-manager-local"));
    app.escape();
    assert!(!app.has_test_id("host-manager"));
    connection.stop();
}

#[test]
fn pinned_profile_locks_address_and_allows_label_edit() {
    let dir = tempfile::Builder::new()
        .prefix("hosts-pinned-")
        .tempdir_in("/tmp")
        .unwrap();
    let storage = dir.path().join("client");
    let store = ProfileStore::new(storage.clone()).unwrap();
    let id = ProfileId::parse("pinned-node").unwrap();
    let catalog = store
        .edit(
            0,
            ProfileEdit::Add {
                id: id.clone(),
                configuration: ProfileDraft::from_url("Pinned Host", "tcp://127.0.0.1:32125")
                    .unwrap(),
            },
        )
        .unwrap();
    let backend = BackendId::parse("pinned-backend").unwrap();
    store
        .validate_dial(catalog.get(&id).unwrap(), &backend)
        .unwrap();

    let connection =
        Rc::new(Connection::start_isolated(dir.path().join("offline.sock"), storage).unwrap());
    TEST_CONNECTION.with(|slot| slot.replace(Some(connection.clone())));
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let mut app = Harness::new(&Root::new::<ConnectedHostShell>(|| ()), 1180.0, 780.0);
    let baseline_inputs = app.inputs.len();

    app.press("Show hosts");
    assert!(
        !app.texts.values().any(|t| t.contains("Disconnect ")),
        "host dropdown menu must not show a Disconnect action"
    );
    assert!(
        !app.texts
            .values()
            .any(|t| t.contains("Retry ") || t.contains("Connect to ")),
        "host dropdown menu must not show inline Retry/Connect actions"
    );
    app.press("Manage hosts");
    wait_for(&clock, &mut app, |app| {
        app.has_test_id("host-profile-details")
    });
    let details_node = app.ids["host-profile-details"];
    assert!(app.core.component_event(
        details_node,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    wait_for(&clock, &mut app, |app| app.labels.contains_key("Edit host"));

    let abs_bounds = |id: nsh_core::NodeId| {
        let frame = app.frames[&id];
        let mut x = frame.origin.x.0;
        let mut y = frame.origin.y.0;
        let mut cur = id;
        while let Some(&parent) = app.parents.get(&cur) {
            if let Some(pf) = app.frames.get(&parent) {
                x += pf.origin.x.0;
                y += pf.origin.y.0;
            }
            cur = parent;
        }
        (x, y, x + frame.size.width.0, y + frame.size.height.0)
    };
    let row_rect = abs_bounds(app.ids["host-profile-details"]);
    let menu_rect = abs_bounds(app.ids["host-profile-menu"]);
    assert!(
        menu_rect.2 > menu_rect.0 && menu_rect.3 > menu_rect.1,
        "host-profile-menu must have positive bounds: {menu_rect:?}"
    );
    assert!(
        menu_rect.0 >= row_rect.0
            && menu_rect.2 <= row_rect.2
            && menu_rect.1 >= row_rect.1
            && menu_rect.3 <= row_rect.3,
        "host-profile-menu {menu_rect:?} must sit inside selected row {row_rect:?}"
    );
    app.press("Edit host");
    assert!(app.disabled[&app.labels["Address"]]);
    assert!(
        app.texts
            .values()
            .any(|t| t.contains("This address is locked"))
    );

    app.change_text("Display name", "Pinned Renamed");
    app.press("Save");
    wait_for(&clock, &mut app, |app| {
        app.inputs.len() == baseline_inputs
            && store.load().unwrap().profiles[0].configuration.label == "Pinned Renamed"
    });
    let updated = store.load().unwrap();
    assert_eq!(
        updated.profiles[0].expected_backend.as_ref(),
        Some(&backend)
    );
    assert_eq!(
        updated.profiles[0].configuration.endpoint,
        ProfileEndpoint::Url {
            url: "tcp://127.0.0.1:32125".into()
        }
    );
    connection.stop();
}

#[test]
fn pair_host_and_client_pages_keep_modal_open() {
    let dir = tempfile::Builder::new()
        .prefix("hosts-pair-")
        .tempdir_in("/tmp")
        .unwrap();
    let storage = dir.path().join("client");
    let connection =
        Rc::new(Connection::start_isolated(dir.path().join("offline.sock"), storage).unwrap());
    TEST_CONNECTION.with(|slot| slot.replace(Some(connection.clone())));
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let mut app = Harness::new(&Root::new::<ConnectedHostShell>(|| ()), 1180.0, 780.0);

    app.press("Show hosts");
    assert!(
        !app.texts.values().any(|t| t.contains("Disconnect ")),
        "host dropdown menu must not show a Disconnect action"
    );
    app.press("Manage hosts");
    assert!(app.has_test_id("host-manager"));
    wait_for(&clock, &mut app, |app| {
        app.has_test_id("host-manager-pair")
            && app.disabled.get(&app.ids["host-manager-pair"]).copied() == Some(false)
    });
    // Offline hosts must not advertise pairing as available.
    assert!(!app.has_test_id("host-pair-device-button"));

    app.press("Pair with host");
    assert!(app.has_test_id("host-manager"));
    assert!(app.has_test_id("pair-refresh-nearby"));
    assert!(!app.has_test_id("pair-code-input"));
    assert!(app.has_test_id("pair-tab-link"));
    let link_tab = app.ids["pair-tab-link"];
    assert_eq!(
        app.disabled.get(&link_tab).copied(),
        Some(false),
        "pair-tab-link disabled"
    );
    assert!(app.core.component_event(
        link_tab,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    assert!(
        app.has_test_id("pair-link-input"),
        "expected pair-link-input after pressing pair-tab-link; ids: {:?}",
        app.ids.keys().collect::<Vec<_>>()
    );
    assert!(app.has_test_id("pair-remote-address-input"));
    assert!(app.has_test_id("pair-submit-link"));
    assert!(
        !app.texts.values().any(|t| t.contains("Connect with link")),
        "link submit button should use concise Pair label"
    );
    // First Escape closes only the layered sub-dialog, keeping host-manager open.
    app.escape();
    assert!(app.has_test_id("host-manager"));
    wait_for(&clock, &mut app, |app| {
        app.has_test_id("host-manager-pair")
            && app.disabled.get(&app.ids["host-manager-pair"]).copied() == Some(false)
    });

    app.escape();
    assert!(!app.has_test_id("host-manager"));
    connection.stop();
}

#[component]
fn PairedRemoteShell() -> impl IntoElement {
    nsh_core::element::set_tokens(tokens());
    let copy = test_copy();
    let settings = SettingsPanel::new(Err("offline".into()));
    let connection = TEST_CONNECTION.with(|slot| slot.borrow_mut().take().unwrap());
    let state = ShellState::new(
        copy,
        WindowNotifications::new(),
        AppHost::new(settings),
        |_, _| {
            let mut snap = Snapshot::connecting(1);
            snap.connected = true;
            let remote_id = ProfileId::parse("paired-remote").unwrap();
            let remote_backend = BackendId::parse("remote-backend").unwrap();
            snap.daemons = vec![DaemonRow {
                id: Some(remote_id),
                key: "paired-remote".into(),
                label: "fedora-texas".into(),
                primary: false,
                endpoint: DaemonEndpointSummary::PairedTls {
                    host: "192.168.31.160".into(),
                    port: 47879,
                    device_id: "dev-mac".into(),
                },
                service: Some(ServiceId {
                    backend: remote_backend.clone(),
                    epoch: 9,
                }),
                hostname: Some("fedora-texas".into()),
                verified_backend: Some(remote_backend),
                connecting: false,
                connected: true,
                connect_supported: true,
                can_manage_host: false,
                can_manage_pairing: true,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: Some(RegistryVersion {
                    generation: "g1".into(),
                    revision: 1,
                }),
                projects: Vec::new(),
                workspaces: Vec::new(),
            }];
            (
                ClientLink {
                    model: signal(snap),
                    connection: Some(connection),
                },
                None,
            )
        },
    );
    surface_shell(state, copy)
}

#[test]
fn paired_remote_host_exposes_pairing_controls() {
    let dir = tempfile::Builder::new()
        .prefix("hosts-remote-pair-")
        .tempdir_in("/tmp")
        .unwrap();
    let storage = dir.path().join("client");
    let store = ProfileStore::new(storage.clone()).unwrap();
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: ProfileId::parse("paired-remote").unwrap(),
                configuration: ProfileDraft {
                    label: "fedora-texas".into(),
                    endpoint: ProfileEndpoint::PairedTls {
                        host: "192.168.31.160".into(),
                        port: 47879,
                        server_pin: format!("sha256:{}", "ab".repeat(32)),
                        device_id: "dev-mac".into(),
                        endpoints: vec!["192.168.31.160".into()],
                    },
                },
            },
        )
        .unwrap();
    let connection =
        Rc::new(Connection::start_isolated(dir.path().join("offline.sock"), storage).unwrap());
    TEST_CONNECTION.with(|slot| slot.replace(Some(connection.clone())));
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let mut app = Harness::new(&Root::new::<PairedRemoteShell>(|| ()), 1180.0, 780.0);

    app.press("Show hosts");
    assert!(
        !app.texts.values().any(|t| t.contains("Disconnect ")),
        "host dropdown menu must not show a Disconnect action"
    );
    assert!(
        !app.texts
            .values()
            .any(|t| t.contains("Retry ") || t.contains("Connect to ")),
        "host dropdown menu must not show inline Retry/Connect actions"
    );
    app.press("Manage hosts");
    wait_for(&clock, &mut app, |app| {
        app.has_test_id("host-profile-details")
    });
    let details_node = app.ids["host-profile-details"];
    assert!(app.core.component_event(
        details_node,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    wait_for(&clock, &mut app, |app| {
        app.has_test_id("host-pair-device-button")
    });
    assert!(
        !app.texts.values().any(|t| t.contains("Disconnect ")),
        "paired host details must not show a temporary Disconnect button"
    );
    app.press("Pair new device");
    assert!(app.texts.values().any(|t| t.contains("fedora-texas")));
    // First Escape dismisses the PairHost sub-dialog back to host details.
    app.escape();
    assert!(app.has_test_id("host-manager"));
    assert!(app.has_test_id("host-pair-device-button"));
    // Verify secondary sub-pages: paired devices and projects.
    assert!(app.has_test_id("host-nav-devices"));
    assert!(app.has_test_id("host-nav-projects"));
    let devices_nav = app.ids["host-nav-devices"];
    assert!(app.core.component_event(
        devices_nav,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    assert!(app.has_test_id("host-pair-device-button"));
    app.escape();
    assert!(app.has_test_id("host-manager"));
    assert!(app.has_test_id("host-nav-projects"));
    let projects_nav = app.ids["host-nav-projects"];
    assert!(app.core.component_event(
        projects_nav,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    assert!(app.has_test_id("host-add-project-button"));
    app.press("Add a project folder");
    assert!(app.has_test_id("add-project-dialog"));
    assert!(app.has_test_id("add-project-tab-existing"));
    assert!(app.has_test_id("add-project-tab-clone"));
    assert!(app.has_test_id("add-project-tab-new"));
    assert!(
        !app.has_test_id("add-project-browse"),
        "Browse button must be hidden for remote hosts"
    );
    app.press("Clone");
    assert!(app.has_test_id("add-project-clone-url"));
    app.press("New folder");
    assert!(app.has_test_id("add-project-new-name"));
    app.escape();
    assert!(!app.has_test_id("add-project-dialog"));
    connection.stop();
}

#[test]
fn add_project_dialog_shows_browse_for_local_host() {
    let dir = tempfile::Builder::new()
        .prefix("add-proj-local-")
        .tempdir_in("/tmp")
        .unwrap();
    let storage = dir.path().join("client");
    let connection =
        Rc::new(Connection::start_isolated(dir.path().join("offline.sock"), storage).unwrap());
    TEST_CONNECTION.with(|slot| slot.replace(Some(connection.clone())));
    let mut app = Harness::without_motion(&Root::new::<LocalProjectShell>(|| ()), 1180.0, 780.0);

    app.press("Add project");
    assert!(app.has_test_id("add-project-dialog"));
    assert!(
        app.has_test_id("add-project-browse"),
        "Browse button must be visible for local Unix hosts"
    );
    app.press("Clone");
    assert!(app.has_test_id("add-project-clone-url"));
    app.press("New folder");
    assert!(app.has_test_id("add-project-new-name"));
    app.escape();
    assert!(!app.has_test_id("add-project-dialog"));
    connection.stop();
}

#[component]
fn LocalProjectShell() -> impl IntoElement {
    nsh_core::element::set_tokens(tokens());
    let copy = test_copy();
    let settings = SettingsPanel::new(Err("offline".into()));
    let connection = TEST_CONNECTION.with(|slot| slot.borrow_mut().take().unwrap());
    let state = ShellState::new(
        copy,
        WindowNotifications::new(),
        AppHost::new(settings),
        |_, _| {
            let mut snap = Snapshot::connecting(1);
            snap.connected = true;
            let local_backend = BackendId::parse("local-backend").unwrap();
            snap.daemons = vec![DaemonRow {
                id: None,
                key: LOCAL_DAEMON_ROW.into(),
                label: "Local".into(),
                primary: true,
                endpoint: DaemonEndpointSummary::Unix {
                    socket: std::path::PathBuf::from("/tmp/local.sock"),
                },
                service: Some(ServiceId {
                    backend: local_backend.clone(),
                    epoch: 1,
                }),
                hostname: Some("mini-texas.local".into()),
                verified_backend: Some(local_backend),
                connecting: false,
                connected: true,
                connect_supported: false,
                can_manage_host: true,
                can_manage_pairing: true,
                member_feed: MemberFeedState::Live,
                link_health: None,
                reconnect: Default::default(),
                error: None,
                registry_version: Some(RegistryVersion {
                    generation: "g1".into(),
                    revision: 1,
                }),
                projects: Vec::new(),
                workspaces: Vec::new(),
            }];
            (
                ClientLink {
                    model: signal(snap),
                    connection: Some(connection),
                },
                None,
            )
        },
    );
    surface_shell(state, copy)
}

#[component]
fn MultiHostAllHostsShell() -> impl IntoElement {
    use octarium_domain::workspace::{ProjectId, WorkspaceId};

    nsh_core::element::set_tokens(tokens());
    let copy = test_copy();
    let settings = SettingsPanel::new(Err("offline".into()));
    let connection = TEST_CONNECTION.with(|slot| slot.borrow_mut().take().unwrap());
    let state = ShellState::new(
        copy,
        WindowNotifications::new(),
        AppHost::new(settings),
        |_, _| {
            let local_backend = BackendId::parse("local-mac").unwrap();
            let remote_backend = BackendId::parse("fedora-texas").unwrap();
            let local_service = ServiceId {
                backend: local_backend.clone(),
                epoch: 1,
            };
            let remote_service = ServiceId {
                backend: remote_backend.clone(),
                epoch: 1,
            };
            let p_local = ProjectId::from_persisted_path(Path::new("/tmp/local-proj")).unwrap();
            let p_remote = ProjectId::from_persisted_path(Path::new("/tmp/ims-web")).unwrap();
            let ws_local = WorkspaceKey {
                backend: local_backend.clone(),
                workspace: WorkspaceId::parse("ws-local").unwrap(),
            };
            let ws_remote = WorkspaceKey {
                backend: remote_backend.clone(),
                workspace: WorkspaceId::parse("ws-remote").unwrap(),
            };
            let local_proj = ProjectRow {
                id: p_local.clone(),
                title: "LocalProj".into(),
                archived: false,
                version: None,
            };
            let remote_proj = ProjectRow {
                id: p_remote.clone(),
                title: "IMSWeb".into(),
                archived: false,
                version: None,
            };
            let local_ws = WorkspaceRow {
                key: ws_local,
                title: "LocalWs".into(),
                project: "LocalProj".into(),
                project_id: p_local,
                checkout: None,
                naming: None,
            };
            let remote_ws = WorkspaceRow {
                key: ws_remote.clone(),
                title: "RemoteWs".into(),
                project: "IMSWeb".into(),
                project_id: p_remote,
                checkout: None,
                naming: None,
            };

            let mut snap = Snapshot::connecting(1);
            snap.connected = true;
            snap.registry_request = Some(1);
            snap.registry_service = Some(remote_service.clone());
            snap.server_hostname = Some("fedora-texas".into());
            snap.projects = vec![remote_proj.clone()];
            snap.workspaces = vec![remote_ws.clone()];
            snap.selected = Some(ws_remote);
            snap.daemons = vec![
                DaemonRow {
                    id: None,
                    key: LOCAL_DAEMON_ROW.into(),
                    label: "Local".into(),
                    primary: true,
                    endpoint: DaemonEndpointSummary::Unix {
                        socket: std::path::PathBuf::from("/tmp/local.sock"),
                    },
                    service: Some(local_service),
                    hostname: Some("mini-texas.local".into()),
                    verified_backend: Some(local_backend),
                    connecting: false,
                    connected: true,
                    connect_supported: false,
                    can_manage_host: true,
                    can_manage_pairing: true,
                    member_feed: MemberFeedState::Live,
                    link_health: None,
                    reconnect: Default::default(),
                    error: None,
                    registry_version: Some(RegistryVersion {
                        generation: "g1".into(),
                        revision: 1,
                    }),
                    projects: vec![local_proj],
                    workspaces: vec![local_ws],
                },
                DaemonRow {
                    id: Some(ProfileId::parse("paired-remote").unwrap()),
                    key: "paired-remote".into(),
                    label: "fedora-texas".into(),
                    primary: false,
                    endpoint: DaemonEndpointSummary::PairedTls {
                        host: "192.168.31.160".into(),
                        port: 47879,
                        device_id: "dev-mac".into(),
                    },
                    service: Some(remote_service),
                    hostname: Some("fedora-texas".into()),
                    verified_backend: Some(remote_backend),
                    connecting: false,
                    connected: true,
                    connect_supported: true,
                    can_manage_host: false,
                    can_manage_pairing: true,
                    member_feed: MemberFeedState::Live,
                    link_health: None,
                    reconnect: Default::default(),
                    error: None,
                    registry_version: Some(RegistryVersion {
                        generation: "g1".into(),
                        revision: 1,
                    }),
                    projects: vec![remote_proj],
                    workspaces: vec![remote_ws],
                },
            ];
            let model = signal(snap);
            (
                ClientLink {
                    model,
                    connection: Some(connection),
                },
                None,
            )
        },
    );
    let model = state.link.model;
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(surface_shell(state, copy))
        .child(
            view()
                .optional_label(Some("Test disconnect remote".into()))
                .on_press(move || {
                    model.update(|m| {
                        m.connected = false;
                        m.daemons[0].connected = true;
                        m.daemons[1].connected = false;
                    });
                }),
        )
}

#[test]
fn all_hosts_view_always_shows_local_and_remote_projects_even_when_remote_is_selected_or_disconnected()
 {
    let dir = tempfile::Builder::new()
        .prefix("all-hosts-ui-")
        .tempdir_in("/tmp")
        .unwrap();
    let storage = dir.path().join("client");
    let connection =
        Rc::new(Connection::start_isolated(dir.path().join("offline.sock"), storage).unwrap());
    TEST_CONNECTION.with(|slot| slot.replace(Some(connection.clone())));
    let mut app =
        Harness::without_motion(&Root::new::<MultiHostAllHostsShell>(|| ()), 1180.0, 780.0);

    for expected in ["LocalProj", "LocalWs", "IMSWeb", "RemoteWs"] {
        assert!(
            app.texts.values().any(|t| t == expected),
            "expected {expected} visible under All hosts; got {:?}",
            app.texts.values().collect::<Vec<_>>()
        );
    }

    // Simulate the selected remote host disconnecting while local Mac stays online.
    app.press("Test disconnect remote");

    for expected in ["LocalProj", "LocalWs", "IMSWeb", "RemoteWs"] {
        assert!(
            app.texts.values().any(|t| t == expected),
            "expected {expected} still visible after remote disconnect; got {:?}",
            app.texts.values().collect::<Vec<_>>()
        );
    }
    let local_ws_btn = app
        .labels
        .iter()
        .find(|(label, _)| label.contains("LocalWs"))
        .map(|(_, id)| *id)
        .expect("LocalWs button label");
    let remote_ws_btn = app
        .labels
        .iter()
        .find(|(label, _)| label.contains("RemoteWs"))
        .map(|(_, id)| *id)
        .expect("RemoteWs button label");
    assert_eq!(app.disabled.get(&local_ws_btn).copied(), Some(false));
    assert_eq!(app.disabled.get(&remote_ws_btn).copied(), Some(true));
    assert_eq!(
        app.disabled.get(&app.ids["sidebar-add-project"]).copied(),
        Some(false)
    );

    connection.stop();
}

#[test]
fn mobile_host_list_keeps_overflow_menu_inside_row_container() {
    let dir = tempfile::Builder::new()
        .prefix("hosts-mobile-ui-")
        .tempdir_in("/tmp")
        .unwrap();
    let storage = dir.path().join("client");
    let store = ProfileStore::new(storage.clone()).unwrap();
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: ProfileId::parse("mobile-node").unwrap(),
                configuration: ProfileDraft::from_url("Mobile node", "tcp://127.0.0.1:32123")
                    .unwrap(),
            },
        )
        .unwrap();
    let connection = Rc::new(
        Connection::start_isolated(dir.path().join("offline.sock"), storage).unwrap(),
    );
    TEST_CONNECTION.with(|slot| slot.replace(Some(connection.clone())));
    let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let insets = nsh_core::EdgeInsets {
        top: Points(59.0),
        right: Points(0.0),
        bottom: Points(34.0),
        left: Points(0.0),
    };
    let mut app = Harness::phone(
        &Root::new::<ConnectedHostShell>(|| ()),
        402.0,
        874.0,
        insets,
        0.0,
    );
    let trigger = app.ids["mobile-workspace-trigger"];
    assert!(app.core.component_event(
        trigger,
        nsh_core::EventKind::Press,
        &nsh_core::EventPayload::None,
    ));
    app.settle();
    app.press("Show hosts");
    app.press("Manage hosts");
    wait_for(&clock, &mut app, |app| {
        app.has_test_id("host-profile-details") && app.has_test_id("host-profile-menu")
    });

    let abs_bounds = |id: nsh_core::NodeId| {
        let frame = app.frames[&id];
        let mut x = frame.origin.x.0;
        let mut y = frame.origin.y.0;
        let mut cur = id;
        while let Some(&parent) = app.parents.get(&cur) {
            if let Some(pf) = app.frames.get(&parent) {
                x += pf.origin.x.0;
                y += pf.origin.y.0;
            }
            cur = parent;
        }
        (x, y, x + frame.size.width.0, y + frame.size.height.0)
    };
    let row_rect = abs_bounds(app.ids["host-profile-details"]);
    let menu_rect = abs_bounds(app.ids["host-profile-menu"]);
    assert!(
        menu_rect.2 > menu_rect.0 && menu_rect.3 > menu_rect.1,
        "mobile host-profile-menu must have positive bounds: {menu_rect:?}"
    );
    assert!(
        menu_rect.0 >= row_rect.0
            && menu_rect.2 <= row_rect.2
            && menu_rect.1 >= row_rect.1
            && menu_rect.3 <= row_rect.3,
        "mobile host-profile-menu {menu_rect:?} must sit inside row {row_rect:?}"
    );

    connection.stop();
}

#[test]
fn host_scope_capture_respects_can_manage_host_independent_of_endpoint() {
    use super::details::HostScope;

    let backend = BackendId::parse("cap-backend").unwrap();
    let row = |endpoint, can_manage_host, can_manage_pairing| DaemonRow {
        id: None,
        key: "cap".into(),
        label: "Cap".into(),
        primary: false,
        endpoint,
        service: Some(ServiceId {
            backend: backend.clone(),
            epoch: 1,
        }),
        hostname: None,
        verified_backend: Some(backend.clone()),
        connecting: false,
        connected: true,
        connect_supported: true,
        can_manage_host,
        can_manage_pairing,
        member_feed: MemberFeedState::Live,
        link_health: None,
        reconnect: Default::default(),
        error: None,
        registry_version: Some(RegistryVersion {
            generation: "g1".into(),
            revision: 1,
        }),
        projects: Vec::new(),
        workspaces: Vec::new(),
    };
    let unix_denied = row(
        DaemonEndpointSummary::Unix {
            socket: std::path::PathBuf::from("/tmp/x.sock"),
        },
        false,
        false,
    );
    assert!(HostScope::capture(Some(&unix_denied)).is_none());

    let remote_allowed = row(
        DaemonEndpointSummary::PairedTls {
            host: "127.0.0.1".into(),
            port: 9000,
            device_id: "dev".into(),
        },
        true,
        true,
    );
    assert!(HostScope::capture(Some(&remote_allowed)).is_some());
}
