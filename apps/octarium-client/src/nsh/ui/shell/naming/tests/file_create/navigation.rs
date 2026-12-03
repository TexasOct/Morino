//! Exercise the registered drawer and real Worker, not a rewritten model scope.
use octarium_api::{
    WorkspaceKey,
    files::operations::{FileCreateObservation, FileOperationStatus},
};
use octarium_ui_files::{browser::FilesScope, view::files::FILES_DRAWER};
use octarium_ui_surface::{Registry, Surface};
use octarium_wire::{catalog::WireWorkspaceDefinition, ids::WirePath};

use super::*;
use crate::{
    management::LocalProfile, persistence::client_store::ClientStore, test_daemon::TestDaemon,
};

thread_local! {
    static LIVE_CONFIG: RefCell<Option<(Connection, std::path::PathBuf, std::path::PathBuf)>> = const { RefCell::new(None) };
}

#[component]
fn LiveFilesDrawer() -> impl IntoElement {
    let _occlusion = octarium_ui_theme::occlusion::Occlusion::install();
    let (connection, socket, client) = LIVE_CONFIG.with(|slot| slot.borrow_mut().take().unwrap());
    let store = ClientStore::open(&client).unwrap();
    let open = crate::preferences::open_profile_preferences(LocalProfile::attach(socket), client);
    let preferences = octarium_ui_settings::preferences::Preferences::start(open).unwrap();
    let state = ViewState::fixture(connection);
    state.install_local_topology(Some(preferences.local_state()), store);
    cleanup(move || drop(preferences));
    let copy = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs))),
        SignalEquals::Never,
    );
    let mut pages = Registry::default();
    crate::nsh::ui::pages::workspace::register_files_for_test(
        &mut pages,
        state.clone(),
        copy.read_only(),
    );
    view()
        .flex_col()
        .w_full()
        .h_full()
        .child(
            nsh_base::button()
                .accessibility_label("Drive naming")
                .on_press(move || {
                    ACTION.with(|s| s.borrow_mut().take().unwrap())(state.clone());
                }),
        )
        .child(pages.mount(Surface::Drawer, FILES_DRAWER.id).unwrap())
}

fn wait<T: 'static>(
    ui: &mut MenuHarness,
    stage: &str,
    read: impl Fn(&ViewState) -> Option<T> + 'static,
) -> T {
    let read = Rc::new(read);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let output = Rc::new(RefCell::new(None));
        let result = output.clone();
        let read = read.clone();
        run(ui, move |state| {
            batch(|| state.poll_connection());
            *result.borrow_mut() = read(&state);
        });
        if let Some(value) = output.borrow_mut().take() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "{stage}: {:?}",
            ui.texts.values().collect::<Vec<_>>()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn select(ui: &mut MenuHarness, target: WorkspaceKey) -> FilesScope {
    let selected = target.clone();
    run(ui, move |state| state.select_workspace(selected));
    wait(ui, "selected tree from Worker", move |state| {
        state.model.with_untracked(|m| {
            m.files
                .scope
                .as_ref()
                .filter(|scope| {
                    m.connected
                        && m.service.is_some()
                        && m.selected.as_ref() == Some(&target)
                        && scope.workspace == target
                        && scope.request == m.request
                        && m.files.tree.is_some()
                })
                .cloned()
        })
    })
}

#[test]
fn daemon_late_create_receipt_does_not_refresh_after_return_to_the_same_lease() {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("files-return-")
        .tempdir_in("/tmp")
        .unwrap();
    let data = directory.path().join("data");
    let socket = directory.path().join("d.sock");
    let daemon = TestDaemon::start_with_environment(
        program,
        &socket,
        &data,
        None,
        "files-return",
        "test",
        &[],
    )
    .unwrap();
    let control = daemon.control();
    let workspace = |name: &str| {
        let root = directory.path().join(name);
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        control.register_project(&root, name, None).unwrap();
        let key = control
            .register_workspace(WireWorkspaceDefinition {
                id: name.into(),
                project: WirePath::from_path(&root).unwrap(),
                checkout: None,
                name: name.into(),
                sessions: vec![],
            })
            .unwrap()
            .workspace
            .to_api()
            .unwrap();
        (key, root)
    };
    let (a, root_a) = workspace("create-a");
    let (b, root_b) = workspace("create-b");
    let client = directory.path().join("client");
    let connection = Connection::start_isolated(socket.clone(), client.clone()).unwrap();
    let (arrived, reply) = mpsc::channel();
    let (release, held) = mpsc::channel();
    connection.probe_file_create_reply(move |observation| {
        if arrived.send(observation.clone()).is_ok() {
            let _ = held.recv_timeout(Duration::from_secs(60));
        }
    });
    assert!(connection.take_files_refresh_attempts().is_empty());
    LIVE_CONFIG.with(|slot| slot.replace(Some((connection, socket, client))));
    let mut ui = MenuHarness::new(&Root::new::<LiveFilesDrawer>(|| ()), 500.0, 700.0);
    wait(&mut ui, "connected", |state| {
        state.model.with_untracked(|m| m.connected.then_some(()))
    });
    let initial = select(&mut ui, a.clone());
    let captured_lease = wait(&mut ui, "A acquired lease", {
        let a = a.clone();
        move |state| state.connection.as_ref().unwrap().files_lease(&a)
    });
    ui.press("New file");
    wait(&mut ui, "directory ready", |state| {
        state
            .file_creation
            .active()
            .get_untracked()
            .and_then(|naming| naming.ready().get_untracked().then_some(()))
    });
    change(&mut ui, "late.txt");
    submit(&mut ui);
    let FileCreateObservation::Record { record } =
        reply.recv_timeout(Duration::from_secs(10)).unwrap()
    else {
        panic!("daemon did not return an original record");
    };
    assert!(matches!(
        record.status,
        FileOperationStatus::Completed { .. }
    ));
    assert!(root_a.join("late.txt").is_file());
    assert!(!root_b.join("late.txt").exists());

    let middle = select(&mut ui, b);
    let returned = select(&mut ui, a.clone());
    assert!(initial.request < middle.request && middle.request < returned.request);
    assert_ne!(initial.incarnation, returned.incarnation);
    let returned_lease = wait(&mut ui, "returned A lease", move |state| {
        state.connection.as_ref().unwrap().files_lease(&a)
    });
    assert!(captured_lease.ptr_eq(&returned_lease));
    let intent = record.intent.clone();
    run(&mut ui, move |state| {
        assert!(!state.file_name_visible());
        let progress = state
            .file_creation
            .active()
            .get_untracked()
            .unwrap()
            .execution()
            .unwrap();
        assert!(!progress.finished && progress.observation.is_none());
        assert_eq!(progress.original.as_ref(), Some(&intent));
    });
    release.send(()).unwrap();
    let observed = wait(&mut ui, "original receipt after returning to A", |state| {
        state
            .file_creation
            .active()
            .get_untracked()?
            .execution()
            .filter(|p| p.finished)?
            .observation
    });
    assert_eq!(observed, FileCreateObservation::Record { record });
    assert!(
        ui.inputs.is_empty(),
        "late completion must not reopen the form"
    );
    run(&mut ui, |state| assert!(state.resume_file_name()));
    assert!(
        ui.texts
            .values()
            .any(|text| text == "File creation is durably confirmed.")
    );
    assert_eq!(ui.inputs.len(), 1);
    assert!(ui.inputs.values().all(|input| !input.editable));
    run(&mut ui, move |state| {
        for _ in 0..3 {
            batch(|| state.poll_connection());
        }
        assert_eq!(
            state.model.with_untracked(|m| m.files.scope.clone()),
            Some(returned)
        );
        let attempts = state
            .connection
            .as_ref()
            .unwrap()
            .take_files_refresh_attempts();
        assert!(
            attempts.is_empty(),
            "old scope attempted {} refresh(es) after return",
            attempts.len()
        );
    });
}
