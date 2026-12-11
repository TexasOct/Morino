//! Real daemon/IPC/worker round trip. Core drives the production composer;
//! native readback events are explicit test inputs, not AppKit acceptance.
use std::{cell::RefCell, path::PathBuf, rc::Rc, thread, time::Instant};

use nsh_core::{
    ApproxTextEngine, Core, EventKind, EventPayload, MountItem, NodeId, Points, Size, element::Root,
};
use octarium_ui_sessions::composer::{
    binding::Proposal,
    protocol::{EditorEvent, EditorSnapshot, EventKind as EditorKind, Selection},
};

use crate::nsh::window::*;

mod files;
mod ownership;
pub(in crate::nsh) mod session_hosts;
mod terminal;

type Action = Box<dyn FnOnce()>;
thread_local! {
    static CONFIG: RefCell<Option<(PathBuf, PathBuf)>> = const { RefCell::new(None) };
    static STATE: RefCell<Option<ViewState>> = const { RefCell::new(None) };
    static ACTION: RefCell<Option<Action>> = const { RefCell::new(None) };
}

#[component]
fn SessionRoundTrip() -> impl IntoElement {
    let (socket, client) = CONFIG.with(|slot| slot.borrow_mut().take().unwrap());
    let store =
        octarium_ui_store::ClientStore::open_on(&client, crate::async_runtime::runtime()).unwrap();
    let state = ViewState::fixture(
        Connection::start_isolated_with(
            socket,
            client,
            crate::nsh::window::lifecycle::install_client_features(),
        )
        .unwrap(),
    );
    // Keep the production topology owner installed even when hydration fails.
    let preferences = octarium_ui_settings::preferences::Preferences::start(|| {
        Err("test: layout preferences unavailable".into())
    })
    .unwrap();
    state.install_local_topology(Some(preferences.local_state()), store);
    cleanup(move || drop(preferences));
    // The app mounts its window plugins at the root; the harness does not run
    // the app root, so mount them here for the frame observers to exist.
    crate::nsh::window::states::mount_test_window(&state);
    STATE.with(|slot| *slot.borrow_mut() = Some(state.clone()));
    let reader = state.clone();
    effect(move || {
        let request = reader.model.with(|m| m.request);
        let service = reader.model.with(|m| m.service.clone());
        let keys = reader.selected.get().into_iter().collect();
        reader
            .connection
            .as_ref()
            .unwrap()
            .feature::<SessionsHandle>()
            .expect("sessions feature installed")
            .set_reading_demand(request, service, keys, None);
    });
    let retained = state.clone();
    view()
        .child(view().w(px(20.0)).h(px(20.0)).on_press(|| {
            ACTION.with(|slot| slot.borrow_mut().take().unwrap())();
        }))
        .child(each(
            move || retained.session_hosts(),
            |host| host.id.clone(),
            move |host, _| {
                let host = host.get_untracked();
                host.mount();
                let proposal = host.composer.clone();
                let events = host.composer;
                native(crate::nsh::native::composer::NAME)
                    .prop("proposal", move || {
                        serde_json::to_value(proposal.editor_proposal()).unwrap()
                    })
                    .on_native_event(move |event: &NativeEvent| {
                        events.editor_event(
                            &serde_json::from_value::<EditorEvent>(event.data.clone()).unwrap(),
                        )
                    })
            },
        ))
}

pub(super) fn mount_session_round_trip(
    socket: PathBuf,
    client: PathBuf,
) -> (Core<ApproxTextEngine>, NodeId) {
    CONFIG.with(|slot| *slot.borrow_mut() = Some((socket, client)));
    let mut core = Core::new(ApproxTextEngine, Size::new(Points(900.0), Points(700.0)));
    core.set_components(nsh_base::registry());
    core.mount_root(&Root::new::<SessionRoundTrip>(|| ()));
    let driver = core
        .commit()
        .unwrap()
        .items
        .iter()
        .find_map(|item| match item {
            MountItem::Events { id, events } if events.contains(EventKind::Press) => Some(*id),
            _ => None,
        })
        .unwrap();
    (core, driver)
}

pub(super) fn run<T: 'static>(
    core: &mut Core<ApproxTextEngine>,
    driver: NodeId,
    f: impl FnOnce(ViewState) -> T + 'static,
) -> T {
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    ACTION.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            let state = STATE.with(|slot| slot.borrow().clone().unwrap());
            *output.borrow_mut() = Some(f(state));
        }))
    });
    assert!(core.component_event(driver, EventKind::Press, &EventPayload::None));
    result.borrow_mut().take().unwrap()
}

fn tick(core: &mut Core<ApproxTextEngine>, driver: NodeId, host: &mut Option<(NodeId, Proposal)>) {
    run(core, driver, |state| batch(|| state.poll_connection()));
    if let Some(batch) = core.commit() {
        for item in batch.items {
            if let MountItem::ComponentProps { id, props } = item {
                for (name, value) in props {
                    if name.as_ref() == "proposal"
                        && let Some(value) = value
                        && let Ok(proposal) = serde_json::from_value::<Proposal>(value)
                    {
                        *host = Some((id, proposal.clone()));
                        emit(
                            core,
                            id,
                            &proposal,
                            EditorKind::Adopted,
                            &proposal.request.text,
                        );
                    }
                }
            }
        }
    }
}

fn emit(
    core: &mut Core<ApproxTextEngine>,
    id: NodeId,
    proposal: &Proposal,
    kind: EditorKind,
    text: &str,
) {
    let event = EditorEvent {
        kind,
        request_id: Some(proposal.request.request_id),
        source: Some(proposal.source.clone()),
        authority_request: Some(proposal.authority_request),
        current: EditorSnapshot {
            text: text.into(),
            selection: Selection::default(),
            editable: proposal.request.editable,
        },
        marked: false,
    };
    assert!(core.component_event(
        id,
        EventKind::NativeEvent,
        &EventPayload::Native {
            name: "editor".into(),
            data: serde_json::to_value(event).unwrap(),
        }
    ));
}

// The daemon drops first so its socket is still present while it stops.
fn draft_round_trip_daemon() -> (
    crate::test_daemon::TestDaemon,
    tempfile::TempDir,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py to build the real daemon");
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let data = directory.path().join("data");
    let socket = data.join("run/daemon.sock");
    let daemon = crate::test_daemon::TestDaemon::start_with_environment(
        program,
        &socket,
        &data,
        None,
        "composer-round-trip",
        "test",
        &[("OCTARIUM_DAEMON_FIXTURE_AGENT", "1")],
    )
    .unwrap();
    assert!(daemon.pid().is_some());
    (daemon, directory, root, socket)
}

#[test]
fn draft_project_picker_survives_menu_owner_disposal() {
    let (daemon, directory, root, socket) = draft_round_trip_daemon();
    let (mut core, driver) = mount_session_round_trip(socket, directory.path().join("client"));
    let mut host = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    while !run(&mut core, driver, |s| s.model.get().connected) {
        assert!(Instant::now() < deadline, "wait for the empty registry");
        tick(&mut core, driver, &mut host);
        thread::sleep(Duration::from_millis(10));
    }
    let project_root = root.clone();
    let status = run(&mut core, driver, move |s| {
        assert!(s.open_draft(None));
        let service = s
            .model
            .with(|model| model.registry_service.clone())
            .unwrap();
        let status = signal(super::DraftProjectAdd::Idle);
        let draft_owner = Owner::current();
        let (menu_owner, ()) = create_root(|| {
            s.pick_draft_project_with(service, status, draft_owner, async move {
                Ok(Some(vec![project_root]))
            });
        });
        assert!(status.get() == super::DraftProjectAdd::Picking);
        // Model the menu exiting before the picker task gets its first poll.
        menu_owner.dispose();
        assert!(!menu_owner.is_live());
        status
    });
    core.run_component_tasks();
    while !run(&mut core, driver, |s| s.draft_project.get().is_some()) {
        assert!(
            Instant::now() < deadline,
            "adding a project should select it in the existing draft"
        );
        tick(&mut core, driver, &mut host);
        thread::sleep(Duration::from_millis(10));
    }
    let registry = daemon.control().registry_snapshot().unwrap();
    assert_eq!(registry.projects.len(), 1);
    assert!(registry.workspaces.is_empty());
    let project = registry.projects[0].id.clone();
    run(&mut core, driver, move |s| {
        assert!(status.get() == super::DraftProjectAdd::Idle);
        assert_eq!(s.page.get(), Page::LocalDraft);
        assert_eq!(s.draft_project.get().unwrap().2, project);
        assert!(s.model.get().workspaces.is_empty());
        assert!(!s.workspace_creation_blocked().get());
    });
}

#[test]
fn daemon_new_workspace_composer_creates_and_sends_in_the_first_session() {
    let (daemon, directory, root, socket) = draft_round_trip_daemon();
    let (mut core, driver) = mount_session_round_trip(socket, directory.path().join("client"));
    let mut host = None;
    let deadline = Instant::now() + Duration::from_secs(30);
    while !run(&mut core, driver, |s| s.model.get().connected) {
        assert!(Instant::now() < deadline, "wait for the empty registry");
        tick(&mut core, driver, &mut host);
        thread::sleep(Duration::from_millis(10));
    }
    let project_root = root.clone();
    let status = run(&mut core, driver, move |s| {
        assert!(s.open_draft(None));
        let service = s
            .model
            .with(|model| model.registry_service.clone())
            .unwrap();
        let status = signal(super::DraftProjectAdd::Idle);
        s.add_draft_project(service, project_root, status);
        assert!(status.get() == super::DraftProjectAdd::Pending);
        status
    });
    while !run(&mut core, driver, |s| s.draft_project.get().is_some()) {
        assert!(
            Instant::now() < deadline,
            "adding a project should select it in the existing draft"
        );
        tick(&mut core, driver, &mut host);
        thread::sleep(Duration::from_millis(10));
    }
    // Bound the failure specifically at registration → first Session Tab.
    let deadline = Instant::now() + Duration::from_secs(10);
    let registry = daemon.control().registry_snapshot().unwrap();
    assert_eq!(registry.projects.len(), 1);
    assert!(registry.workspaces.is_empty());
    let project = registry.projects[0].id.clone();
    run(&mut core, driver, move |s| {
        assert!(status.get() == super::DraftProjectAdd::Idle);
        assert_eq!(s.page.get(), Page::LocalDraft);
        assert_eq!(s.draft_project.get().unwrap().2, project);
        assert!(s.model.get().workspaces.is_empty());
        assert!(!s.workspace_creation_blocked().get());
    });
    daemon
        .control()
        .select_project_agent(&root, "fixture")
        .unwrap();

    let mut requested = false;
    let first_title = "首条消息创建工作区";
    let mut workspace = None;
    let receipt = FirstPromptReceipt::default();
    loop {
        tick(&mut core, driver, &mut host);
        if !requested && run(&mut core, driver, |s| !s.workspace_creation_blocked().get()) {
            let receipt = receipt.clone();
            assert!(run(&mut core, driver, move |s| {
                let model = s.model.get();
                let project = model.projects.first().unwrap().id.clone();
                assert_eq!(s.page.get(), Page::LocalDraft);
                assert!(model.workspaces.is_empty());
                s.create_workspace(
                    project,
                    FirstSession {
                        initial: octarium_api::commands::SessionInitialState {
                            agent: Some("fixture".into()),
                            name: Some(first_title.into()),
                            ..Default::default()
                        },
                        text: format!("{first_title} fixture-slow"),
                        images: Vec::new(),
                        receipt,
                    },
                    true,
                )
            }));
            requested = true;
        }
        if workspace.is_none() {
            workspace = run(&mut core, driver, move |s| {
                let model = s.model.get();
                let selected = model.selected.as_ref()?;
                let session = s.current()?;
                assert_eq!(&session.key.workspace, selected);
                assert_eq!(s.page.get(), Page::Workspace);
                assert_eq!(
                    feature_states()
                        .sessions_store()
                        .map(octarium_ui_sessions::store::len)
                        .unwrap_or_default(),
                    1
                );
                let pane = Pane::new(&s.active());
                assert_eq!(
                    pane.items().get(),
                    vec![octarium_ui_sessions::window::identity::item(
                        &session.key.clone()
                    )]
                );
                assert_eq!(session.title, first_title);
                assert_eq!(
                    model
                        .workspaces
                        .iter()
                        .find(|row| &row.key == selected)?
                        .title,
                    first_title
                );
                Some(selected.clone())
            });
            if workspace.is_some() {
                assert!(
                    receipt.lock().unwrap().is_none(),
                    "internal tab admission must not wait for delivery"
                );
                assert!(
                    run(&mut core, driver, |s| s.first_send_held()),
                    "admission must not reveal the empty session"
                );
            }
        }
        if *receipt.lock().unwrap() == Some(true)
            && workspace.is_some()
            && run(&mut core, driver, |s| {
                !s.first_send_held()
                    && s.current().is_some_and(|row| {
                        format!("{:?}", row.transcript).contains("fixture response")
                    })
            })
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "workspace round trip stalled: requested={requested} workspace={workspace:?} receipt={:?}; {}",
            *receipt.lock().unwrap(),
            run(&mut core, driver, |s| {
                let model = s.model.get();
                format!(
                    "status={:?}; registered={}; sessions={}; error={:?}; row={:?}; proposal={:?}; source={:?}",
                    model.status,
                    model.workspaces.len(),
                    feature_states()
                        .sessions_store()
                        .map(octarium_ui_sessions::store::len)
                        .unwrap_or_default(),
                    model.error,
                    s.current().map(|r| (
                        r.composer.status.clone(),
                        r.composer.editable,
                        r.composer.sendable
                    )),
                    s.selected_host().and_then(|h| h.composer.editor_proposal()),
                    s.selected_host()
                        .and_then(|h| h.composer.permission_source())
                )
            })
        );
        thread::sleep(Duration::from_millis(10));
    }
    let workspace = workspace.expect("New workspace with its first session");
    // Drive the production queue/worker receipts. Never inject resolve_close.
    use octarium_domain::workspace::WorkspaceFileId;

    use crate::nsh::window::pane::projection::Pane;
    macro_rules! wait_close {
        ($check:expr) => {{
            let until = Instant::now() + Duration::from_secs(30);
            fn typed_check<F: Fn(ViewState) -> bool + Clone>(check: F) -> F {
                check
            }
            let check = typed_check($check);
            loop {
                tick(&mut core, driver, &mut host);
                if run(&mut core, driver, check.clone()) {
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "close round trip stalled [{}]: {:?}",
                    stringify!($check),
                    run(&mut core, driver, |s| (
                        s.closes.get().requests,
                        feature_states()
                            .sessions_store()
                            .map(octarium_ui_sessions::store::rows)
                            .unwrap_or_default()
                            .iter()
                            .map(|r| (r.key.clone(), r.incarnation, r.generation))
                            .collect::<Vec<_>>(),
                        s.model.get().error
                    ))
                );
                thread::sleep(Duration::from_millis(10));
            }
        }};
    }
    let key = run(&mut core, driver, |s| s.current().unwrap().key.clone());
    let closed_key = key.clone();
    run(&mut core, driver, move |s| {
        let active = s.active();
        let pane = Pane::new(&active);
        assert!(
            !s.navigation_blocked(),
            "a retained composition or activation still blocks close admission"
        );
        assert!(
            pane.items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(&key.clone())),
            "the close action must use the actual owning pane"
        );
        let expected = {
            let model = s.model.get_untracked();
            let row = feature_states()
                .sessions_store()
                .map(octarium_ui_sessions::store::rows)
                .unwrap_or_default()
                .into_iter()
                .find(|row| row.key == key)
                .unwrap();
            crate::nsh::window::pane::placement::ResourcePlacementId {
                workspace: key.workspace.clone(),
                resource: octarium_ui_sessions::window::identity::resource(
                    &octarium_ui_sessions::window::identity::SessionIdentity {
                        key: key.clone(),
                        authority_request: model.request,
                        service: model.service.clone(),
                        incarnation: row.incarnation,
                        generation: row.generation,
                        revision: row.revision,
                    },
                ),
            }
        };
        assert_eq!(
            s.placements.with(|p| p.resources.get(&expected).copied()),
            Some(active.leaf_id()),
            "the admitted tab must track the current observed close resource: expected={expected:?}, stored={:?}",
            s.placements.with(|p| p.resources.clone())
        );
        pane.close(&octarium_ui_sessions::window::identity::item(&key));
        let queue = s.closes.get();
        assert!(
            !queue.requests.is_empty(),
            "ordinary close did not admit a request: unavailable={}",
            queue.unavailable
        );
        assert_eq!(
            queue.requests.last().unwrap().phase,
            crate::nsh::window::closing::ClosePhase::Pending,
            "the idle session should close without confirmation"
        );
    });
    wait_close!(|s| s.closes.get().requests.is_empty());
    wait_close!(move |_| !feature_states()
        .sessions_store()
        .map(octarium_ui_sessions::store::rows)
        .unwrap_or_default()
        .iter()
        .any(|row| row.key == closed_key));

    assert_eq!(
        run(&mut core, driver, |s| s.model.get().error),
        None,
        "successful session close must not publish a diagnostic"
    );
    std::fs::write(root.join("canonical.rs"), "fn canonical() {}\n").unwrap();
    let file = WorkspaceFileId::new("canonical.rs").unwrap();
    let target = file.clone();
    let editor = run(&mut core, driver, move |s| {
        let editor = s
            .connection
            .as_ref()
            .unwrap()
            .feature::<crate::nsh::window::FilesHandle>()
            .unwrap()
            .editor(&s.model.get().selected.unwrap())
            .unwrap();
        editor.open(editor.view().scope.unwrap(), target).unwrap();
        editor
    });
    let ready = editor.clone();
    wait_close!(move |_| ready.view().documents.iter().any(|d| d.editable));
    run(&mut core, driver, move |s| {
        let pane = Pane::new(&s.active());
        let workspace = s
            .model
            .with_untracked(|model| model.selected.clone())
            .expect("fixture selects a workspace");
        let item = octarium_ui_files::plugin::kernel::item(workspace, file.clone());
        pane.open_file(item.clone());
        pane.close(&item);
        assert_eq!(
            s.closes.get().requests.last().unwrap().phase,
            crate::nsh::window::closing::ClosePhase::Pending,
            "the clean editor should close without confirmation"
        );
    });
    wait_close!(|s| s.closes.get().requests.is_empty());
    assert!(editor.view().documents.is_empty());

    let binding = run(&mut core, driver, |s| {
        let pane = Pane::new(&s.active());
        pane.open_terminal();
        let Some(request) = pane
            .selected()
            .get()
            .as_ref()
            .and_then(octarium_ui_terminal::kernel::TerminalTabs::request)
        else {
            panic!("new terminal selected");
        };
        s.connection
            .as_ref()
            .unwrap()
            .feature::<crate::nsh::window::TerminalHandle>()
            .unwrap()
            .retained(request)
            .unwrap()
    });
    let launched = binding.clone();
    wait_close!(move |_| launched
        .controller
        .latest()
        .is_some_and(|v| v.state == octarium_ui_terminal::controller::TerminalState::Running));
    // The default slot is not the pane's identity. Keep an idle sibling current
    // so this check deterministically covers a retained, nondefault terminal.
    let sibling = run(&mut core, driver, |s| {
        s.connection
            .as_ref()
            .unwrap()
            .feature::<crate::nsh::window::TerminalHandle>()
            .unwrap()
            .create()
            .unwrap()
    });
    assert_ne!(sibling.request, binding.request);
    // A → B → A must reuse the exact binding/controller and keep A's acquired
    // PTY lane alive even after session close authorities for A are withdrawn.
    let other = daemon
        .control()
        .register_workspace(octarium_wire::catalog::WireWorkspaceDefinition {
            id: "terminal-parking".into(),
            project: octarium_wire::ids::WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Terminal parking".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    // Registry snapshots may refuse while the durable read-index refresh owns
    // the mutex. The production worker does not replay failed business calls.
    // Simulate a fresh explicit selection only for this exact pre-acquire read
    // refusal; never retry acquisition failures or unknown outcomes.
    for destination in [other, workspace.clone()] {
        let target = destination.clone();
        run(&mut core, driver, move |s| s.select_workspace(target));
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            tick(&mut core, driver, &mut host);
            let expected = destination.clone();
            let (ready, refused_snapshot) = run(&mut core, driver, move |s| {
                let model = s.model.get();
                let current = model.selected.as_ref() == Some(&expected);
                (
                    current && model.service.is_some(),
                    current
                        && model.status == Status::ObservationUnavailable
                        && model.error.as_deref()
                            == Some(
                                "the daemon refused the operation: Busy: the workspace registry is contended; retry",
                            ),
                )
            });
            if ready {
                break;
            }
            assert!(
                Instant::now() < until,
                "explicit workspace selection stalled: {:?}",
                run(&mut core, driver, |s| s.model.get().error)
            );
            if refused_snapshot {
                let target = destination.clone();
                run(&mut core, driver, move |s| s.select_workspace(target));
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
    let parked = binding.clone();
    let restored = run(&mut core, driver, move |s| {
        s.connection
            .as_ref()
            .unwrap()
            .feature::<crate::nsh::window::TerminalHandle>()
            .unwrap()
            .retained(parked.request)
    })
    .expect("the original terminal tab must remain retained");
    assert_eq!(restored.request, binding.request);
    assert_eq!(restored.scope, binding.scope);
    assert_eq!(
        restored.controller.generation(),
        binding.controller.generation()
    );
    assert_ne!(restored.authority_request, binding.authority_request);
    assert_eq!(
        restored.controller.latest().unwrap().state,
        octarium_ui_terminal::controller::TerminalState::Running
    );
    let request = binding.request;
    run(&mut core, driver, move |s| {
        Pane::new(&s.active()).select(octarium_ui_terminal::kernel::TerminalTabs::item(
            request, None,
        ));
    });
    let closing_request = binding.request;
    run(&mut core, driver, move |s| {
        let pane = Pane::new(&s.active());
        pane.close(&octarium_ui_terminal::kernel::TerminalTabs::item(
            closing_request,
            None,
        ));
        let id = s.closes.get().requests.last().unwrap().id;
        assert!(pane.confirm_close(id).is_some());
    });
    wait_close!(|s| s.closes.get().requests.is_empty());
    assert_eq!(
        binding.controller.latest().unwrap().state,
        octarium_ui_terminal::controller::TerminalState::Closed
    );
    run(&mut core, driver, move |s| {
        let pane = Pane::new(&s.active());
        pane.open_terminal();
        let Some(request) = pane
            .selected()
            .get()
            .as_ref()
            .and_then(octarium_ui_terminal::kernel::TerminalTabs::request)
        else {
            panic!("new terminal selected");
        };
        let reopened = s
            .connection
            .as_ref()
            .unwrap()
            .feature::<crate::nsh::window::TerminalHandle>()
            .unwrap()
            .retained(request)
            .unwrap();
        assert_ne!(reopened.request, binding.request);
    });
    run(&mut core, driver, |s| s.connection.as_ref().unwrap().stop());
    STATE.with(|slot| slot.borrow_mut().take());
    drop(core);
    daemon.shutdown();
}
