//! Exercise the production tile demand against a real daemon. The Core
//! harness delivers layout events but does not stand in for AppKit acceptance.
use std::{
    thread,
    time::{Duration, Instant},
};

use octarium_api::{Command, CommandResult, RequestPoll, SessionKey, WorkspaceKey};
use octarium_protocol::ClientIdentity;
use octarium_wire::{catalog::WireWorkspaceDefinition, ids::WirePath};

use super::*;
use crate::{
    RemoteWorkspace,
    nsh::{
        ui::pages::workspace::opening_inspector_space,
        window::{feature_states, model::Status},
    },
    runtime::Connection,
};

thread_local! {
    static CONNECTION: RefCell<Option<Connection>> = const { RefCell::new(None) };
    static WINDOW: RefCell<Option<(ViewState, Signal<bool>, Layout)>> = const { RefCell::new(None) };
    static ACTION: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

#[component]
fn DetailTiles() -> impl IntoElement {
    let state = ViewState::fixture(CONNECTION.with(|slot| slot.borrow_mut().take().unwrap()));
    let settings = signal(false);
    provide_context(crate::nsh::ui::notifications::Notifications::new());
    let copy = signal_with(
        Rc::new(RefCell::new(octarium_i18n::I18n::new(
            SupportedLocale::EnUs,
        ))),
        SignalEquals::Never,
    );
    state.attach_copy(copy.read_only());
    let layout = Layout::new(&state, &Pane::new(&state));
    WINDOW.with(|slot| *slot.borrow_mut() = Some((state.clone(), settings, layout.clone())));
    let measured = layout.clone();
    let visible = crate::nsh::ui::pages::workspace::workspace_visible(&state, settings);
    let inspector = workspace_inspector(state.clone(), layout.clone(), copy.read_only());
    let reserved = opening_inspector_space(&state, &layout);
    view()
        .w_full()
        .h_full()
        .flex_col()
        .on_layout(move |bounds: &Bounds<Points>| measured.measured(bounds))
        .child(
            view()
                .optional_label(Some("Detail test action".into()))
                .on_press(|| {
                    ACTION.with(|slot| slot.borrow_mut().take().unwrap())();
                }),
        )
        .child(
            workspace_area(&layout, visible)
                .child(workspace_tiles(
                    state,
                    layout,
                    computed(|| None),
                    (visible, None),
                    (
                        computed(|| "monospace".into()),
                        computed(octarium_ui_terminal::view::TerminalFont::default),
                    ),
                    copy.read_only(),
                    None,
                ))
                .child(inspector)
                .child(reserved),
        )
}

fn run<T: 'static>(
    app: &mut MenuHarness,
    action: impl FnOnce(ViewState, Signal<bool>, Layout) -> T + 'static,
) -> T {
    run_in_frames(app, action, |_| {})
}

fn run_in_frames<T: 'static>(
    app: &mut MenuHarness,
    action: impl FnOnce(ViewState, Signal<bool>, Layout) -> T + 'static,
    frame: impl FnMut(&MenuHarness),
) -> T {
    let value = Rc::new(RefCell::new(None));
    let result = value.clone();
    ACTION.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move || {
            let (state, settings, layout) = WINDOW.with(|slot| slot.borrow().clone().unwrap());
            *result.borrow_mut() = Some(action(state, settings, layout));
        }))
    });
    app.press_in_frames("Detail test action", frame);
    value.borrow_mut().take().unwrap()
}

fn wait_for(
    app: &mut MenuHarness,
    label: &str,
    ready: impl Fn(&ViewState) -> bool + Clone + 'static,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ready = ready.clone();
        let (done, details, rows, error) = run(app, move |state, _, _| {
            batch(|| state.poll_connection());
            let done = ready(&state);
            let details = octarium_ui_sessions::store::history(
                feature_states().sessions_store().expect("sessions store"),
            )
            .keys()
            .cloned()
            .collect::<Vec<_>>();
            let rows = octarium_ui_sessions::store::len(
                feature_states().sessions_store().expect("sessions store"),
            );
            let error = state.model.with(|model| model.error.clone());
            (done, details, rows, error)
        });
        if done {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{label}: detail={details:?}, rows={rows}, error={error:?}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[derive(Clone, Copy)]
struct SwitchFrames {
    layout: Duration,
    dock: Duration,
    first_history: Duration,
    all_histories: Duration,
}

impl SwitchFrames {
    fn report(self, selection: &str) {
        let Self {
            layout,
            dock,
            first_history,
            all_histories,
        } = self;
        eprintln!(
            "PROBE {selection} layout {layout:?}, dock {dock:?}, first history {first_history:?}, all histories {all_histories:?}"
        );
    }
}

/// Track target geometry, authorized Dock, and rendered history separately.
fn switch_with_progressive_frames(
    app: &mut MenuHarness,
    key: WorkspaceKey,
    markers: &[String],
) -> SwitchFrames {
    let pane = run(app, |state, _, _| {
        state.leaf_focus.with(|refs| {
            refs[&octarium_ui_window::dock::tiling::LeafId(0)]
                .node()
                .unwrap()
        })
    });
    let started = Instant::now();
    let frames = std::cell::Cell::new(None);
    let observing_target = Rc::new(std::cell::Cell::new(false));
    let mut dock = None;
    let mut layout = None;
    let mut first_history = None;
    let mut opening_panes = 0;
    let mut capture = |app: &MenuHarness| {
        let drawn = |node| {
            app.frames
                .get(&node)
                .is_some_and(|frame| frame.size.width.0 > 0.0 && frame.size.height.0 > 0.0)
        };
        opening_panes = opening_panes.max(
            app.texts
                .iter()
                .filter(|(node, text)| text.as_str() == "Opening workspace…" && drawn(**node))
                .count(),
        );
        if opening_panes == markers.len() {
            layout.get_or_insert_with(|| started.elapsed());
        }
        if !observing_target.get() || !drawn(pane) {
            return;
        }
        let dock = *dock.get_or_insert_with(|| started.elapsed());
        if frames.get().is_some() {
            return;
        }
        let ready = markers
            .iter()
            .filter(|marker| {
                app.texts
                    .iter()
                    .any(|(&node, text)| text.contains(marker.as_str()) && drawn(node))
            })
            .count();
        if ready > 0 {
            let first_history = *first_history.get_or_insert_with(|| started.elapsed());
            if ready == markers.len() {
                frames.set(Some(SwitchFrames {
                    layout: layout.unwrap_or(dock),
                    dock,
                    first_history,
                    all_histories: started.elapsed(),
                }));
            }
        }
    };
    let target = key.clone();
    run_in_frames(app, move |s, _, _| s.select_workspace(target), &mut capture);
    loop {
        let target = key.clone();
        let observing = observing_target.clone();
        run_in_frames(
            app,
            move |state, _, _| {
                batch(|| state.poll_connection());
                observing.set(state.model.with(|m| {
                    m.status == Status::Observing && m.selected.as_ref() == Some(&target)
                }));
            },
            &mut capture,
        );
        if let Some(frames) = frames.take() {
            if opening_panes != 0 {
                assert_eq!(
                    opening_panes,
                    markers.len(),
                    "opening must use the target layout"
                );
            }
            return frames;
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{key:?} did not render all selected histories"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn visible_tiles_park_readings_without_releasing_sessions() {
    let _runtime = crate::async_runtime::runtime().enter();
    let directory = tempfile::Builder::new()
        .prefix("tiles-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let socket = directory.path().join("d.sock");
    let daemon = crate::test_daemon::TestDaemon::start_with_environment(
        std::env::var_os("OCTARIUM_TEST_DAEMON").expect("use scripts/test_client_daemon.py"),
        &socket,
        directory.path().join("data"),
        None,
        "detail-tiles",
        "test",
        &[
            ("OCTARIUM_DAEMON_FIXTURE_AGENT", "1"),
            ("HOME", directory.path().to_str().unwrap()),
        ],
    )
    .unwrap();
    let control = daemon.control();
    control.register_project(&root, "Tiles", None).unwrap();
    control.select_project_agent(&root, "fixture").unwrap();
    let key = control
        .register_workspace(WireWorkspaceDefinition {
            id: "tiles".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Tiles".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let workspace = RemoteWorkspace::open_key(
        &socket,
        key.clone(),
        ClientIdentity {
            name: "tiles-seed".into(),
            version: "test".into(),
        },
    )
    .unwrap();
    let create = || -> SessionKey {
        let receipt = workspace
            .backend()
            .command(Command::CreateSession {
                workspace: key.clone(),
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match receipt.try_poll() {
                Ok(RequestPoll::Pending) => {}
                Ok(RequestPoll::Ready(Ok(CommandResult::SessionCreated(key)))) => return key,
                Err(error) if error.code == octarium_api::ErrorCode::Busy => {}
                other => panic!("session creation failed: {other:?}"),
            }
            assert!(Instant::now() < deadline, "session creation timed out");
            thread::sleep(Duration::from_millis(5));
        }
    };
    let a = create();
    let b = create();
    CONNECTION.with(|slot| {
        *slot.borrow_mut() = Some(
            Connection::start_isolated_with(
                socket,
                directory.path().join("client"),
                crate::nsh::window::install_client_features_for_test(),
            )
            .unwrap(),
        )
    });
    let mut app = MenuHarness::new(&Root::new::<DetailTiles>(|| ()), 1100.0, 760.0);
    wait_for(&mut app, "connected", |s| s.model.with(|m| m.connected));
    run(&mut app, move |s, _, _| s.select_workspace(key));
    wait_for(&mut app, "membership", |_s| {
        octarium_ui_sessions::store::len(feature_states().sessions_store().expect("sessions store"))
            == 2
    });
    run(&mut app, {
        let (a, b) = (a.clone(), b.clone());
        move |s, _, _| {
            s.select_session(a);
            let right = s.split_leaf(Axis::Horizontal).unwrap();
            s.for_leaf(right.0).select_session(b);
        }
    });
    let both = {
        let (a, b) = (a.clone(), b.clone());
        move |_s: &ViewState| {
            let history = octarium_ui_sessions::store::history(
                feature_states().sessions_store().expect("sessions store"),
            );
            history.contains_key(&a) && history.contains_key(&b)
        }
    };
    wait_for(&mut app, "both visible", both.clone());
    let namespaces = |app: &mut MenuHarness| {
        run(app, |_s, _, _| {
            octarium_ui_sessions::store::rows(
                feature_states().sessions_store().expect("sessions store"),
            )
            .into_iter()
            .map(|row| (row.key.clone(), row.reading_namespace))
            .collect::<std::collections::HashMap<_, _>>()
        })
    };
    let initial = namespaces(&mut app);
    assert!(initial.values().all(|namespace| *namespace != 0));
    run(&mut app, |_, settings, _| settings.set(true));
    wait_for(&mut app, "settings parks both", |_s| {
        octarium_ui_sessions::store::history(
            feature_states().sessions_store().expect("sessions store"),
        )
        .is_empty()
            && octarium_ui_sessions::store::len(
                feature_states().sessions_store().expect("sessions store"),
            ) == 2
    });
    assert_eq!(namespaces(&mut app), initial);
    run(&mut app, |_, settings, _| settings.set(false));
    wait_for(&mut app, "settings close reopens both", both.clone());
    assert_eq!(namespaces(&mut app), initial);

    app.core
        .set_viewport(nsh_core::Size::new(px(260.0), px(760.0)));
    app.settle();
    wait_for(&mut app, "compact keeps only displayed tile", |_s| {
        octarium_ui_sessions::store::history(
            feature_states().sessions_store().expect("sessions store"),
        )
        .len()
            == 1
            && octarium_ui_sessions::store::len(
                feature_states().sessions_store().expect("sessions store"),
            ) == 2
    });
    assert_eq!(namespaces(&mut app), initial);
    app.core
        .set_viewport(nsh_core::Size::new(px(1100.0), px(760.0)));
    app.settle();
    wait_for(&mut app, "wide restores both details", both);
    assert_eq!(namespaces(&mut app), initial);
    // The Inspector still targets the active leaf's selected session while a
    // file or terminal surface is showing instead of the session panes.
    run(&mut app, |s, _, _| {
        for id in s.retained_leaf_ids() {
            s.for_leaf(id.0).primary_surface.set(false);
        }
    });
    wait_for(&mut app, "no session surfaces", |_s| {
        octarium_ui_sessions::store::history(
            feature_states().sessions_store().expect("sessions store"),
        )
        .is_empty()
    });
    let expected = run(&mut app, |s, _, layout| {
        use crate::nsh::ui::shell::layout::AuxiliaryPage;
        let key = s
            .active_session()
            .get()
            .expect("retained Inspector session");
        layout.show_auxiliary(&s, AuxiliaryPage::Subagents);
        key
    });
    wait_for(
        &mut app,
        "Inspector alone requests its selected session",
        move |_s| {
            let history = octarium_ui_sessions::store::history(
                feature_states().sessions_store().expect("sessions store"),
            );
            history.len() == 1 && history.contains_key(&expected)
        },
    );
    run(&mut app, |s, _, layout| layout.close_auxiliary(&s));
    wait_for(&mut app, "closing Inspector releases its detail", |_s| {
        octarium_ui_sessions::store::history(
            feature_states().sessions_store().expect("sessions store"),
        )
        .is_empty()
    });
    WINDOW.with(|slot| slot.borrow_mut().take());
    drop(app);
    daemon.shutdown();
}

#[test]
fn multiple_large_split_panes_cold_restore_and_load_together() {
    cold_restore_split_panes(250, 20_000, false);
}

#[test]
fn cold_and_warm_workspaces_restore_all_selected_readings() {
    cold_restore_split_panes(4, 16, true);
}

#[test]
fn probe_realistic_large_split_workspace_timings() {
    use octarium_domain::workspace::{
        DesktopLayout, LayoutAxis, LayoutNode, WorkspacePanelPayload, encode_panel_snapshot,
    };
    use octarium_ui_store::ClientStore;
    use octarium_ui_workspace::controller::{WorkspaceController, content::ContentLayout};
    let _logging = crate::logging::start_workspace_probe();

    let directory = tempfile::Builder::new()
        .prefix("probe-real-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().join("project");
    let sessions_dir = directory.path().join("sessions");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&sessions_dir).unwrap();
    let root = root.canonicalize().unwrap();
    let socket = directory.path().join("d.sock");

    let write_session = |id: &str, count: usize, pad: usize, max_line: usize| {
        let mut out = format!(
            "{}\n",
            serde_json::json!({"type":"session","version":3,"id":id,"cwd":root})
        );
        let filler = "x".repeat(pad);
        let big_filler = "y".repeat(max_line);
        let mut parent: Option<String> = None;
        for i in 0..count {
            let msg_id = format!("{id}-m{i}");
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            let content = if i == 0 {
                format!("first turn {filler}")
            } else if i == count.saturating_sub(5) && max_line > 0 {
                format!("{id} message {i} {big_filler}")
            } else {
                format!("{id} message {i} {filler}")
            };
            let line = serde_json::json!({
                "type": "message",
                "id": msg_id,
                "parentId": parent,
                "message": {"role": role, "content": content}
            });
            out.push_str(&line.to_string());
            out.push('\n');
            parent = Some(msg_id);
        }
        std::fs::write(sessions_dir.join(format!("{id}.jsonl")), out).unwrap();
    };

    // Match ws-16135: 8 sessions (left selected=1.15MB/220 lines, right selected=16.2MB/3539 lines, etc.)
    let specs = [
        ("left-0", 1200, 7500, 0),         // ~9 MB
        ("left-sel", 220, 5000, 70000),    // ~1.15 MB
        ("left-2", 400, 5000, 0),          // ~2 MB
        ("right-0", 4500, 4400, 0),        // ~20 MB
        ("right-1", 100, 2000, 0),         // ~200 KB
        ("right-2", 200, 2000, 0),         // ~400 KB
        ("right-3", 3800, 4500, 0),        // ~17.4 MB
        ("right-sel", 3539, 4300, 824000), // ~16.2 MB with 824KB line
    ];
    for (id, count, pad, big) in specs {
        write_session(id, count, pad, big);
    }
    write_session("other-ws", 1052, 5600, 2_200_000); // ~8.1 MB

    let daemon = crate::test_daemon::TestDaemon::start_with_environment(
        std::env::var_os("OCTARIUM_TEST_DAEMON").expect("use scripts/test_client_daemon.py"),
        &socket,
        directory.path().join("data"),
        Some(&sessions_dir),
        "probe-real",
        "test",
        &[("HOME", directory.path().to_str().unwrap())],
    )
    .unwrap();
    let control = daemon.control();
    control.register_project(&root, "RealProbe", None).unwrap();
    let key = control
        .register_workspace(WireWorkspaceDefinition {
            id: "ws-main".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "RealProbe".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let other_ws = control
        .register_workspace(WireWorkspaceDefinition {
            id: "ws-other".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "OtherWs".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();

    let seed_workspace = |key: &WorkspaceKey| {
        crate::async_runtime::block_on(control.open_workspace_key_async(
            key.clone(),
            None,
            tokio::time::sleep,
        ))
        .unwrap_or_else(|error| panic!("acquire seed workspace {key:?}: {error:?}"))
    };
    let remote = seed_workspace(&key);
    let mut keys = Vec::new();
    for (name, _, _, _) in specs {
        let sk = SessionKey {
            workspace: key.clone(),
            session: octarium_domain::SessionId::new(name),
        };
        let result = remote
            .backend()
            .command(Command::OpenSessionAt {
                session: sk.clone(),
                source: octarium_api::commands::SessionOpenSource::SavedFile(
                    sessions_dir
                        .join(format!("{name}.jsonl"))
                        .canonicalize()
                        .unwrap(),
                ),
                workspace_root: root.clone(),
            })
            .unwrap()
            .wait_timeout(Duration::from_secs(20))
            .unwrap();
        assert!(
            matches!(&result, RequestPoll::Ready(Ok(CommandResult::SessionOpened(opened))) if opened == &sk),
            "seed session {sk:?}: {result:?}"
        );
        keys.push(sk);
    }
    drop(remote);

    let other_remote = seed_workspace(&other_ws);
    let other_session = SessionKey {
        workspace: other_ws.clone(),
        session: octarium_domain::SessionId::new("other-ws"),
    };
    let result = other_remote
        .backend()
        .command(Command::OpenSessionAt {
            session: other_session.clone(),
            source: octarium_api::commands::SessionOpenSource::SavedFile(
                sessions_dir.join("other-ws.jsonl").canonicalize().unwrap(),
            ),
            workspace_root: root.clone(),
        })
        .unwrap()
        .wait_timeout(Duration::from_secs(20))
        .unwrap();
    assert!(
        matches!(&result, RequestPoll::Ready(Ok(CommandResult::SessionOpened(opened))) if opened == &other_session),
        "seed session {other_session:?}: {result:?}"
    );
    drop(other_remote);

    // Restart daemon (cold daemon)
    daemon.shutdown();
    let daemon = crate::test_daemon::TestDaemon::start_with_environment(
        std::env::var_os("OCTARIUM_TEST_DAEMON").expect("use scripts/test_client_daemon.py"),
        &socket,
        directory.path().join("data"),
        Some(&sessions_dir),
        "probe-real",
        "test",
        &[("HOME", directory.path().to_str().unwrap())],
    )
    .unwrap();

    let client_dir = directory.path().join("client");
    let store = ClientStore::open_on(&client_dir, crate::async_runtime::runtime()).unwrap();
    let mk_tab = |sk: &SessionKey| {
        encode_panel_snapshot(&WorkspacePanelPayload::Session(sk.session.clone()))
    };
    let layout = DesktopLayout {
        version: DesktopLayout::VERSION,
        active_leaf: 1,
        focus: None,
        closed_session_tab_ids: Vec::new(),
        session_tab_labels: Default::default(),
        root: LayoutNode::Split {
            axis: LayoutAxis::Horizontal,
            ratio: 0.52,
            first: Box::new(LayoutNode::Leaf {
                id: 0,
                tabs: vec![mk_tab(&keys[0]), mk_tab(&keys[1]), mk_tab(&keys[2])],
                selected: Some(1),
            }),
            second: Box::new(LayoutNode::Leaf {
                id: 1,
                tabs: vec![
                    mk_tab(&keys[3]),
                    mk_tab(&keys[4]),
                    mk_tab(&keys[5]),
                    mk_tab(&keys[6]),
                    mk_tab(&keys[7]),
                ],
                selected: Some(4),
            }),
        },
    };
    ContentLayout::read(&store, &key)
        .commit(&mut WorkspaceController::default(), &store, &layout)
        .unwrap();
    let other_layout = DesktopLayout {
        active_leaf: 0,
        root: LayoutNode::Leaf {
            id: 0,
            tabs: vec![mk_tab(&other_session)],
            selected: Some(0),
        },
        ..layout
    };
    ContentLayout::read(&store, &other_ws)
        .commit(&mut WorkspaceController::default(), &store, &other_layout)
        .unwrap();

    CONNECTION.with(|slot| {
        *slot.borrow_mut() = Some(
            Connection::start_isolated_with(
                socket,
                client_dir,
                crate::nsh::window::install_client_features_for_test(),
            )
            .unwrap(),
        )
    });
    let mut app = MenuHarness::new(&Root::new::<DetailTiles>(|| ()), 1500.0, 800.0);
    run(&mut app, move |state, _, _| {
        state.install_local_topology(None, store);
    });
    wait_for(&mut app, "connected", |s| s.model.with(|m| m.connected));

    let markers = vec![
        "left-sel message ".to_owned(),
        "right-sel message ".to_owned(),
    ];
    switch_with_progressive_frames(&mut app, key.clone(), &markers).report("cold ws-main");

    run(&mut app, |state, _, _| {
        state
            .connection
            .as_ref()
            .unwrap()
            .prewarm_after_window_layout();
    });
    switch_with_progressive_frames(
        &mut app,
        other_ws.clone(),
        &["other-ws message ".to_owned()],
    )
    .report("neighbor after startup prewarm enabled");

    switch_with_progressive_frames(&mut app, key, &markers).report("warm return ws-main");

    WINDOW.with(|slot| slot.borrow_mut().take());
    drop(app);
    daemon.shutdown();
}

fn cold_restore_split_panes(message_count: usize, message_bytes: usize, check_warm: bool) {
    use octarium_domain::workspace::{
        DesktopLayout, LayoutAxis, LayoutNode, WorkspacePanelPayload, encode_panel_snapshot,
    };
    use octarium_ui_store::ClientStore;

    use octarium_ui_workspace::controller::{WorkspaceController, content::ContentLayout};

    let directory = tempfile::Builder::new()
        .prefix("multi-split-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().join("project");
    let sessions_dir = directory.path().join("sessions");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&sessions_dir).unwrap();
    let root = root.canonicalize().unwrap();
    let socket = directory.path().join("d.sock");

    let write_session = |id: &str, count: usize, pad: usize| {
        let mut out = format!(
            "{}\n",
            serde_json::json!({"type":"session","version":3,"id":id,"cwd":root})
        );
        let filler = "x".repeat(pad);
        let mut parent: Option<String> = None;
        for i in 0..count {
            let msg_id = format!("{id}-m{i}");
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            // The tab can use the first message as its title. Only subsequent
            // readings carry the marker used by the first-frame assertion.
            let content = if i == 0 {
                format!("first turn {filler}")
            } else {
                format!("{id} message {i} {filler}")
            };
            let line = serde_json::json!({
                "type": "message",
                "id": msg_id,
                "parentId": parent,
                "message": {"role": role, "content": content}
            });
            out.push_str(&line.to_string());
            out.push('\n');
            parent = Some(msg_id);
        }
        std::fs::write(sessions_dir.join(format!("{id}.jsonl")), out).unwrap();
    };
    let ids = ["pane-one", "pane-two", "pane-three"];
    for id in ids {
        write_session(id, message_count, message_bytes);
    }

    let daemon = crate::test_daemon::TestDaemon::start_with_environment(
        std::env::var_os("OCTARIUM_TEST_DAEMON").expect("use scripts/test_client_daemon.py"),
        &socket,
        directory.path().join("data"),
        Some(&sessions_dir),
        "multi-split",
        "test",
        &[("HOME", directory.path().to_str().unwrap())],
    )
    .unwrap();
    let control = daemon.control();
    control.register_project(&root, "MultiSplit", None).unwrap();
    let key = control
        .register_workspace(WireWorkspaceDefinition {
            id: "multi-split".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "MultiSplit".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let neighbor = check_warm.then(|| {
        write_session("neighbor-session", 4, 16);
        control
            .register_workspace(WireWorkspaceDefinition {
                id: "neighbor".into(),
                project: WirePath::from_path(&root).unwrap(),
                checkout: None,
                name: "Neighbor".into(),
                sessions: vec![],
            })
            .unwrap()
            .workspace
            .to_api()
            .unwrap()
    });

    let remote = control.open_workspace_key(key.clone()).unwrap();
    let open_at = |name: &str| {
        let sk = SessionKey {
            workspace: key.clone(),
            session: octarium_domain::SessionId::new(name),
        };
        let result = remote
            .backend()
            .command(Command::OpenSessionAt {
                session: sk.clone(),
                source: octarium_api::commands::SessionOpenSource::SavedFile(
                    sessions_dir
                        .join(format!("{name}.jsonl"))
                        .canonicalize()
                        .unwrap(),
                ),
                workspace_root: root.clone(),
            })
            .unwrap()
            .wait_timeout(Duration::from_secs(10))
            .unwrap();
        assert!(
            matches!(
                result,
                RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
            ),
            "{result:?}"
        );
        sk
    };
    let keys: Vec<_> = ids.into_iter().map(open_at).collect();
    drop(remote);
    daemon.shutdown();

    let daemon = crate::test_daemon::TestDaemon::start_with_environment(
        std::env::var_os("OCTARIUM_TEST_DAEMON").expect("use scripts/test_client_daemon.py"),
        &socket,
        directory.path().join("data"),
        Some(&sessions_dir),
        "multi-split",
        "test",
        &[("HOME", directory.path().to_str().unwrap())],
    )
    .unwrap();

    // The neighbor will auto-select the first open session in an empty dock.
    // Keep its lease across the switch so the initial control includes it.
    let _neighbor_lease = neighbor.as_ref().map(|key| {
        let remote = daemon.control().open_workspace_key(key.clone()).unwrap();
        let source = sessions_dir.join("neighbor-session.jsonl");
        let result = remote
            .backend()
            .command(Command::OpenSessionAt {
                session: SessionKey {
                    workspace: key.clone(),
                    session: octarium_domain::SessionId::new("neighbor-session"),
                },
                source: octarium_api::commands::SessionOpenSource::SavedFile(source),
                workspace_root: root.clone(),
            })
            .unwrap()
            .wait_timeout(Duration::from_secs(10))
            .unwrap();
        assert!(matches!(
            result,
            RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
        ));
        remote
    });

    let client_dir = directory.path().join("client");
    let store = ClientStore::open_on(&client_dir, crate::async_runtime::runtime()).unwrap();
    let leaf = |id: u32, session: &SessionKey| {
        Box::new(LayoutNode::Leaf {
            id,
            tabs: vec![encode_panel_snapshot(&WorkspacePanelPayload::Session(
                session.session.clone(),
            ))],
            selected: Some(0),
        })
    };
    let layout = DesktopLayout {
        version: DesktopLayout::VERSION,
        active_leaf: 0,
        focus: None,
        closed_session_tab_ids: Vec::new(),
        session_tab_labels: Default::default(),
        root: LayoutNode::Split {
            axis: LayoutAxis::Horizontal,
            ratio: 0.34,
            first: leaf(0, &keys[0]),
            second: Box::new(LayoutNode::Split {
                axis: LayoutAxis::Horizontal,
                ratio: 0.5,
                first: leaf(1, &keys[1]),
                second: leaf(2, &keys[2]),
            }),
        },
    };
    ContentLayout::read(&store, &key)
        .commit(&mut WorkspaceController::default(), &store, &layout)
        .unwrap();

    CONNECTION.with(|slot| {
        *slot.borrow_mut() = Some(
            Connection::start_isolated_with(
                socket,
                client_dir,
                crate::nsh::window::install_client_features_for_test(),
            )
            .unwrap(),
        )
    });
    let mut app = MenuHarness::new(&Root::new::<DetailTiles>(|| ()), 1500.0, 800.0);
    run(&mut app, move |state, _, _| {
        state.install_local_topology(None, store);
    });
    wait_for(&mut app, "connected", |s| s.model.with(|m| m.connected));
    let markers = ids.map(|id| format!("{id} message "));
    switch_with_progressive_frames(&mut app, key.clone(), &markers);

    let expected = keys.clone();
    let expected_len = message_count
        .min(octarium_ui_sessions::controller::details::INITIAL_DETAIL_TIMELINE_LIMIT as usize);
    wait_for(&mut app, "all 3 split panes loaded", move |_s| {
        let history = octarium_ui_sessions::store::history(
            feature_states().sessions_store().expect("sessions store"),
        );
        let rows = octarium_ui_sessions::store::rows(
            feature_states().sessions_store().expect("sessions store"),
        );
        expected.iter().all(|sk| {
            history
                .get(sk)
                .is_some_and(|view| view.has_earlier == (expected_len < message_count))
                && rows
                    .iter()
                    .any(|row| &row.key == sk && row.transcript.len() == expected_len)
        })
    });
    if let Some(neighbor) = neighbor {
        switch_with_progressive_frames(&mut app, neighbor, &["neighbor-session message ".into()]);
        switch_with_progressive_frames(&mut app, key, &markers);
    }

    WINDOW.with(|slot| slot.borrow_mut().take());
    drop(app);
    daemon.shutdown();
}
