use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use nsh_core::{element::Root, prelude::*};
use octarium_api::BackendId;
use octarium_domain::settings::locale::SupportedLocale;
use octarium_ui_workspace::snapshot::Snapshot;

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
        Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    )
    .read_only()
}

#[component]
fn OfflineShell() -> impl IntoElement {
    nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
    let copy = test_copy();
    let settings = octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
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
    nsh_core::element::set_tokens(octarium_ui_kit::style::tokens());
    let copy = test_copy();
    let settings = octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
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
    let connection = Rc::new(
        Connection::start_isolated(dir.path().join("offline.sock"), storage.clone()).unwrap(),
    );
    TEST_CONNECTION.with(|slot| slot.replace(Some(connection.clone())));
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let mut app = Harness::new(&Root::new::<ConnectedHostShell>(|| ()), 1180.0, 780.0);
    let baseline_inputs = app.inputs.len();
    let store = ProfileStore::new(storage).unwrap();

    app.press("Show hosts");
    app.press("Manage hosts");
    assert!(app.has_test_id("host-manager"));
    assert!(app.has_test_id("host-manager-local"));
    wait_for(&clock, &mut app, |app| app.labels.contains_key("Add host"));
    assert!(!app.labels.contains_key("Remove host"));

    app.press("View host");
    assert!(app.labels.contains_key("Secure listener"));
    assert_eq!(
        app.inputs.len(),
        baseline_inputs,
        "opening local details asks for no TLS configuration"
    );
    app.press("Back");

    app.press("Add host");
    app.change_text("Display name", "New node");
    app.change_text("Address", "tcp://127.0.0.1:32123");
    app.press("Save");
    wait_for(&clock, &mut app, |app| {
        app.inputs.len() == baseline_inputs && app.labels.contains_key("Edit host")
    });
    assert_eq!(
        store.load().unwrap().profiles[0].configuration.label,
        "New node"
    );

    app.press("Edit host");
    app.change_text("Display name", "Renamed node");
    app.press("Save");
    wait_for(&clock, &mut app, |app| {
        app.inputs.len() == baseline_inputs && app.labels.contains_key("Remove host")
    });
    assert_eq!(
        store.load().unwrap().profiles[0].configuration.label,
        "Renamed node"
    );

    app.press("Remove host");
    assert!(app.labels.contains_key("Remove host"));
    app.press("Remove host");
    wait_for(&clock, &mut app, |app| {
        !app.labels.contains_key("Remove host") && store.load().unwrap().profiles.is_empty()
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
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let mut app = Harness::new(&Root::new::<ConnectedHostShell>(|| ()), 1180.0, 780.0);
    let baseline_inputs = app.inputs.len();

    app.press("Show hosts");
    app.press("Manage hosts");
    wait_for(&clock, &mut app, |app| app.labels.contains_key("Edit host"));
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
    let clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let _guard = clock.enter();
    let mut app = Harness::new(&Root::new::<ConnectedHostShell>(|| ()), 1180.0, 780.0);

    app.press("Show hosts");
    app.press("Manage hosts");
    assert!(app.has_test_id("host-manager"));
    wait_for(&clock, &mut app, |app| {
        app.has_test_id("host-pair-device-button")
    });

    app.press("Pair new device");
    assert!(app.has_test_id("host-manager"));
    assert!(app.labels.contains_key("Back"));
    app.press("Back");

    wait_for(&clock, &mut app, |app| app.has_test_id("host-manager-pair"));
    app.press("Pair with host");
    assert!(app.has_test_id("host-manager"));
    assert!(app.has_test_id("pair-link-input"));
    assert!(app.has_test_id("pair-remote-address-input"));
    assert!(app.has_test_id("pair-refresh-nearby"));

    app.escape();
    assert!(!app.has_test_id("host-manager"));
    connection.stop();
}
