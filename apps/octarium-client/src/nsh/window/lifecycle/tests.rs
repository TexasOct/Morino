use crate::nsh::window::feature_states;
use nsh_core::element::reactive::Runtime;
use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use octarium_ui_sessions::reading::row::{RowRecord, SessionRow};

use super::*;

thread_local! {
    static FILES_CONNECTION: std::cell::RefCell<Option<Connection>> = const { std::cell::RefCell::new(None) };
}

#[component]
fn FilesWakeFixture() -> impl IntoElement {
    let state = ViewState::fixture(FILES_CONNECTION.with(|slot| slot.borrow_mut().take().unwrap()));
    crate::nsh::window::states::mount_test_window(&state);
    let poll = state.clone();
    view()
        .child(text(move || {
            feature_states()
                .files
                .as_ref()
                .and_then(|files| files.publication().view.error.clone())
                .unwrap_or_default()
        }))
        .child(
            nsh_base::button()
                .accessibility_label("Poll window")
                .on_press(move || poll.poll_connection()),
        )
}

#[test]
fn files_publication_reaches_the_window_on_one_frame_poll() {
    use nsh_core::element::Root;

    use octarium_ui_window::menu::tests::MenuHarness;

    use crate::runtime::tests::files_create::Harness;

    let (connection, mut runtime) = Harness::new().detach();
    FILES_CONNECTION.with(|slot| *slot.borrow_mut() = Some(connection));
    let mut ui = MenuHarness::new(&Root::new::<FilesWakeFixture>(|| ()), 320.0, 240.0);
    ui.settle();
    let error = "Files wake delivered";
    assert!(!ui.texts.values().any(|s| s == error));
    runtime.publish_files_error(error);
    // One explicit frame poll lands the publication; no timer advances.
    ui.press("Poll window");
    ui.settle();
    assert!(ui.texts.values().any(|s| s == error));
}

#[test]
fn accepted_publication_preserves_equality_and_settles_leaf_waits() {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(|| {
        let state = ViewState::fixture_unavailable();
        crate::nsh::window::states::mount_test_window(&state);
        state
    });
    let leaf = state.for_leaf(0);
    let workspace = WorkspaceKey {
        backend: BackendId::parse("publication-test").unwrap(),
        workspace: WorkspaceId::parse("workspace").unwrap(),
    };
    let key = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("session"),
    };
    let publications = Rc::new(Cell::new(0));
    let observed = publications.clone();
    let model = state.model;
    let (observer, ()) = create_root(move || {
        effect(move || {
            model.with(|_| ());
            observed.set(observed.get() + 1);
        });
    });
    let mut next = Model::connecting(1);
    next.selected = Some(workspace.clone());
    let publication = octarium_ui_sessions::runtime::SessionsPublication {
        sessions: vec![SessionRow::from_record(RowRecord {
            reading_namespace: 0,
            key: key.clone(),
            title: "session".into(),
            state: octarium_domain::RuntimeState::Dormant,
            revision: 1,
            generation: None,
            incarnation: None,
            transcript: Default::default(),
            composer: Default::default(),
            completion: Default::default(),
            agent: Default::default(),
            session_settings: Default::default(),
            subagents: Default::default(),
            stop: Default::default(),
            queue: Default::default(),
            recovery_status: String::new(),
            permissions: vec![],
            permission_timeout: None,
            history_error: None,
        })],
        watermarks: octarium_ui_sessions::controller::mailbox::Watermarks {
            agent: 5,
            ..Default::default()
        },
        creation_settled: 6,
        ..Default::default()
    };
    // The Sessions plugin lands its publication in the store before the model
    // is published, so the composer/selection callbacks read the same facts.
    let stage = |publication| {
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.apply(publication, false);
            });
        }
    };
    stage(publication);
    leaf.agent_awaiting.set(Some(5));
    leaf.session_awaiting.set(Some(6));
    batch(|| state.publish_accepted_model(next.clone()));
    assert_eq!(leaf.agent_awaiting.get(), None);
    assert_eq!(leaf.session_awaiting.get(), None);
    assert_eq!(publications.get(), 2);
    // Equal accepted frames still settle local waits but must not notify Model readers.
    leaf.agent_awaiting.set(Some(5));
    leaf.session_awaiting.set(Some(6));
    batch(|| state.publish_accepted_model(next.clone()));
    assert_eq!(leaf.agent_awaiting.get(), None);
    assert_eq!(leaf.session_awaiting.get(), None);
    assert_eq!(publications.get(), 2);
    // Creation follow-up must read the newly published row, not the previous model.
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| {
            store.created = Some((7, key.clone()));
            store.creation_settled = 7;
        });
    }
    leaf.session_awaiting.set(Some(7));
    batch(|| state.publish_accepted_model(next.clone()));
    assert_eq!(leaf.selected.get(), Some(key));
    assert_eq!(leaf.session_awaiting.get(), None);
    // Marked text defers selection reconciliation until composition releases it.
    if let Some(signal) = feature_states().sessions_store() {
        signal.update(|store| store.rows.clear());
    }
    feature_states().files().window().composing.set(true);
    batch(|| state.publish_accepted_model(next.clone()));
    assert!(leaf.selected.get().is_some());
    feature_states().files().window().composing.set(false);
    batch(|| state.publish_accepted_model(next));
    assert_eq!(leaf.selected.get(), None);
    observer.dispose();
    owner.dispose();
}
