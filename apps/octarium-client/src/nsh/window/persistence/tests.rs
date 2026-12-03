mod restart;

use nsh_core::element::reactive::{Runtime, create_root};
use octarium_ui_surface::dock::tiling::Edge;

use crate::nsh::window::persistence::*;

pub(super) fn run(test: impl FnOnce(ViewState, SessionKey, SessionKey)) {
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(ViewState::fixture_unavailable);
    let (state, a, b) = crate::nsh::window::drag::tests::populate(state);
    test(state, a, b);
    owner.dispose();
}

/// The Git tabs currently placed in `leaf`, in tab order.
fn git_tabs(
    state: &ViewState,
    leaf: octarium_ui_surface::dock::tiling::LeafId,
) -> Vec<octarium_ui_git::view::git::tiled::GitTile> {
    let workspace = state
        .selected_workspace
        .get_untracked()
        .expect("fixture workspace");
    state.placements.with_untracked(|placements| {
        placements
            .destinations
            .get(&(workspace, leaf))
            .map(|destinations| {
                destinations
                    .items
                    .iter()
                    .filter_map(|item| item.as_git().cloned())
                    .collect()
            })
            .unwrap_or_default()
    })
}

#[test]
fn git_window_is_a_transient_tab_in_the_active_leaf() {
    use octarium_ui_git::{reader::GitScope, view::git::tiled::GitTile};

    run(|state, session, _| {
        let workspace = session.workspace;
        let original = state.dock_snapshot(&workspace);
        let root = state.topology.with(|tree| tree.active());
        let leaf = state.leaf_id();
        let window = |request| GitTile {
            scope: GitScope {
                workspace: workspace.clone(),
                request,
                incarnation: 1,
            },
            target: None,
        };
        assert!(state.open_tab(PaneItem::git(window(1))));
        // No split: a Git window is a tab in the pane the reader was in.
        assert_eq!(state.topology.with(|tree| tree.leaves()), vec![root]);
        assert_eq!(git_tabs(&state, leaf), vec![window(1)]);
        // Reopening the same window focuses it instead of duplicating the tab.
        assert!(state.open_tab(PaneItem::git(window(1))));
        assert_eq!(git_tabs(&state, leaf), vec![window(1)]);
        // Git tabs are transient: the saved layout stays byte-identical.
        assert_eq!(state.dock_snapshot(&workspace), original);
        let pane = Pane::new(&state.for_leaf(leaf.0));
        let item = pane
            .selected()
            .get_untracked()
            .expect("the Git tab is selected");
        pane.close(&item);
        assert!(git_tabs(&state, leaf).is_empty());
        assert_eq!(state.topology.with(|tree| tree.leaves()), vec![root]);
    });
}

#[test]
fn distinct_git_scopes_open_distinct_tabs_and_never_persist() {
    use octarium_ui_git::{reader::GitScope, view::git::tiled::GitTile};

    run(|state, session, _| {
        let workspace = session.workspace;
        let original = state.dock_snapshot(&workspace);
        let leaf = state.leaf_id();
        let window = |request| GitTile {
            scope: GitScope {
                workspace: workspace.clone(),
                request,
                incarnation: 1,
            },
            target: None,
        };
        assert!(state.open_tab(PaneItem::git(window(1))));
        assert!(state.open_tab(PaneItem::git(window(2))));
        assert_eq!(git_tabs(&state, leaf), vec![window(1), window(2)]);
        // Reopening the newest scope focuses it without adding a third tab.
        assert!(state.open_tab(PaneItem::git(window(2))));
        assert_eq!(git_tabs(&state, leaf), vec![window(1), window(2)]);
        assert_eq!(state.dock_snapshot(&workspace), original);
    });
}

#[test]
fn desktop_round_trip_keeps_split_order_selected_and_active_leaf() {
    run(|state, a, b| {
        let capture = state
            .capture_tab_drag(PaneItem::session(a.clone()))
            .unwrap();
        let target = state.drop_tab_at(&capture, LeafId(0), Edge::Left).unwrap();
        let workspace = a.workspace.clone();
        let saved = state.dock_snapshot(&workspace);
        assert_eq!(saved.active_leaf, target.0 as u32);
        state
            .restore_dock(&workspace, &topology::snapshot(&Tiling::default()))
            .unwrap();
        state.restore_dock(&workspace, &saved).unwrap();
        assert_eq!(state.dock_snapshot(&workspace), saved);
        assert_eq!(
            Pane::new(&state.for_leaf(0)).items().get(),
            vec![PaneItem::session(b)]
        );
        assert_eq!(
            Pane::new(&state.for_leaf(target.0)).items().get(),
            vec![PaneItem::session(a)]
        );
    });
}

#[test]
fn dock_snapshot_can_run_after_drag_listener_owner_is_disposed() {
    run(|state, a, _| {
        let capture = state
            .capture_tab_drag(PaneItem::session(a.clone()))
            .unwrap();
        state.drop_tab_at(&capture, LeafId(0), Edge::Right).unwrap();
        let expected = state.dock_snapshot(&a.workspace);
        let (listener, ()) = create_root(|| ());
        // Drag publication can unmount the source row before its release listener
        // reaches the checkpoint. The window and its retained state remain live.
        listener.run(|| {
            listener.dispose();
            assert_eq!(state.dock_snapshot(&a.workspace), expected);
        });
    });
}

#[test]
fn daemon_multiple_terminal_layout_round_trip_preserves_exact_owners() {
    use std::time::{Duration, Instant};

    use crate::runtime::Connection;
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    let data = dir.path().join("data");
    let socket = data.join("run/daemon.sock");
    let daemon = crate::test_daemon::TestDaemon::start_with_environment(
        program,
        &socket,
        &data,
        None,
        "terminal-restore",
        "test",
        &[],
    )
    .unwrap();
    daemon
        .control()
        .register_project(&root, "Terminal", None)
        .unwrap();
    let workspace = daemon
        .control()
        .register_workspace(octarium_wire::catalog::WireWorkspaceDefinition {
            id: "terminal-restore".into(),
            project: octarium_wire::ids::WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Restore".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, state) = create_root(|| {
        // Terminal layout does not need the production frame timer/Core executor.
        let mut state = ViewState::fixture_unavailable();
        state.connection = Some(std::rc::Rc::new(
            Connection::start_isolated(socket, dir.path().join("client")).unwrap(),
        ));
        state
    });
    let wait = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(model) = state.connection.as_ref().unwrap().take() {
                state.model.set(model.into());
            }
            if ready() {
                break;
            }
            assert!(Instant::now() < deadline, "terminal restore stalled");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&|| state.model.get().connected);
    state.select_workspace(workspace.clone());
    wait(&|| {
        state.model.get().status == Status::Observing
            && state
                .connection
                .as_ref()
                .unwrap()
                .terminal()
                .is_some_and(|b| b.authority_request == state.model.get().request)
    });
    let connection = state.connection.as_ref().unwrap();
    let a = connection.create_terminal().unwrap();
    let b = connection.create_terminal().unwrap();
    let pane = Pane::new(&state.for_leaf(0));
    pane.open_terminal_binding(a.request);
    pane.open_terminal_binding(b.request);
    let capture = state
        .capture_tab_drag(PaneItem::terminal(b.request))
        .unwrap();
    let right = state.drop_tab_at(&capture, LeafId(0), Edge::Right).unwrap();
    let saved = state.dock_snapshot(&workspace);
    state
        .restore_dock(&workspace, &topology::snapshot(&Tiling::default()))
        .unwrap();
    state.restore_dock(&workspace, &saved).unwrap();
    assert_eq!(state.dock_snapshot(&workspace), saved);
    assert_eq!(
        Pane::new(&state.for_leaf(0)).items().get(),
        vec![PaneItem::terminal(a.request)]
    );
    assert_eq!(
        Pane::new(&state.for_leaf(right.0)).items().get(),
        vec![PaneItem::terminal(b.request)]
    );
    assert_eq!(
        connection.retained_terminal(a.request).unwrap().scope,
        a.scope
    );
    assert_eq!(
        connection.retained_terminal(b.request).unwrap().scope,
        b.scope
    );
    // A duplicate logical ID is rejected before any new runtime owner exists.
    let mut duplicate = topology::snapshot(&Tiling::default());
    let LayoutNode::Leaf { tabs, .. } = &mut duplicate.root else {
        unreachable!()
    };
    let tab = encode_panel_snapshot(&WorkspacePanelPayload::Terminal(a.scope.terminal().clone()));
    *tabs = vec![tab.clone(), tab];
    let count = connection.terminal_bindings().unwrap().len();
    assert!(state.restore_dock(&workspace, &duplicate).is_err());
    assert_eq!(connection.terminal_bindings().unwrap().len(), count);
    assert_eq!(state.dock_snapshot(&workspace), saved);
    // Validated restoration directly opens every exact logical terminal once.
    wait(&|| {
        [a.clone(), b.clone()].iter().all(|binding| {
            binding.controller.latest().is_some_and(|v| {
                v.state == octarium_ui_terminal::controller::TerminalState::Running
            })
        })
    });
    let restored_generations = [a.controller.generation(), b.controller.generation()];
    state.restore_dock(&workspace, &saved).unwrap();
    assert_eq!(
        [a.controller.generation(), b.controller.generation()],
        restored_generations
    );
    pane.open_terminal();
    let Some(created) = pane
        .selected()
        .get()
        .as_ref()
        .and_then(PaneItem::as_terminal)
    else {
        panic!("new terminal selected");
    };
    assert_ne!(created, a.request);
    assert_ne!(created, b.request);
    let launched = connection.retained_terminal(created).unwrap();
    wait(&|| {
        launched.controller.latest().is_some_and(|view| {
            view.state == octarium_ui_terminal::controller::TerminalState::Running
        })
    });
    let generation = launched.controller.generation();
    // Exercise a native hook injected at invocation time into this ordinary
    // shell, not a managed-agent launch or a process-name-only observation.
    let executable = root.join("fixture-claude");
    let settings_path = root.join("native-settings");
    std::fs::write(&executable, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 2.1.89; exit; fi\n[ \"$1\" = --settings ] || exit 90\nprintf '%s' \"$2\" > native-settings\nwhile read -r line; do :; done\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let send = |sequence, bytes| {
        let id = octarium_ui_terminal::controller::OperationId {
            mount: 1,
            generation,
            epoch: 1,
            sequence,
        };
        let mut receipt = launched.controller.write(id, bytes).unwrap();
        let applied = crate::async_runtime::block_on(async {
            tokio::time::timeout(Duration::from_secs(5), receipt.recv()).await
        })
        .unwrap()
        .unwrap();
        assert_eq!(applied.id, id);
        applied.result.unwrap();
    };
    send(
        1,
        format!("OCTARIUM_CLAUDE_BIN='{}' claude\n", executable.display()).into_bytes(),
    );
    wait(&|| settings_path.is_file());
    let settings = std::fs::read_to_string(settings_path).unwrap();
    let settings: serde_json::Value =
        serde_json::from_slice(&std::fs::read(settings).unwrap()).unwrap();
    let command = settings["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    use std::io::Write;
    let mut hook = std::process::Command::new("/bin/sh")
        .args(["-c", command])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    hook.stdin.take().unwrap().write_all(br#"{"hook_event_name":"SessionStart","source":"startup","session_id":"fixture-session","session_title":"Fixture Claude"}"#).unwrap();
    assert!(hook.wait().unwrap().success());
    use octarium_api::terminal_agents::{
        TerminalAgentCoverage, TerminalAgentKind, TerminalAgentLifecycle,
    };
    wait(&|| {
        launched.controller.latest().is_some_and(|view| {
            view.agent.as_ref().is_some_and(|agent| {
                agent.kind == TerminalAgentKind::ClaudeCode
                    && agent.session_name.as_deref() == Some("Fixture Claude")
                    && agent.coverage == TerminalAgentCoverage::Partial
                    && agent.lifecycle == TerminalAgentLifecycle::Alive
            })
        })
    });
    send(2, vec![3]);
    wait(&|| {
        launched.controller.latest().is_some_and(|view| {
            view.agent
                .as_ref()
                .is_none_or(|agent| agent.lifecycle == TerminalAgentLifecycle::Exited)
        })
    });
    assert_eq!(
        launched.controller.generation(),
        generation,
        "dynamic agent exit preserves the shell PTY"
    );
    pane.open_terminal_binding(a.request);
    pane.open_terminal_binding(created);
    assert_eq!(launched.controller.generation(), generation);
    assert_eq!(a.controller.generation(), restored_generations[0]);
    // Selecting a restored tab retains its original launch.
    pane.select(PaneItem::terminal(a.request));
    wait(&|| {
        a.controller.latest().is_some_and(|view| {
            view.state == octarium_ui_terminal::controller::TerminalState::Running
        })
    });
    let a_generation = a.controller.generation();
    pane.select(PaneItem::terminal(a.request));
    assert_eq!(
        a.controller.generation(),
        a_generation,
        "selecting Running never restarts"
    );
    assert_eq!(
        b.controller.generation(),
        restored_generations[1],
        "unselected restored terminal retains its original launch"
    );
    a.controller.close(1000, a_generation).unwrap();
    wait(&|| {
        a.controller.latest().is_some_and(|view| {
            view.state == octarium_ui_terminal::controller::TerminalState::Closed
        })
    });
    launched.controller.close(999, generation).unwrap();
    wait(&|| {
        launched.controller.latest().is_some_and(|view| {
            view.state == octarium_ui_terminal::controller::TerminalState::Closed
        })
    });
    connection.stop();
    owner.dispose();
    daemon.shutdown();
}

#[test]
fn defaults_are_logical_ordered_and_do_not_reopen_closed_tabs() {
    run(|state, a, b| {
        state.model.update(|m| m.status = Status::Observing);
        state.placements.set(Placements::default());
        for leaf in state.leaves.get() {
            leaf.selected.set(None);
        }
        state
            .closed_tabs
            .update(|tabs| tabs.push((a.workspace.clone(), PaneItem::session(a.clone()))));
        state.reconcile_dock_tabs();
        assert_eq!(
            Pane::new(&state).items().get(),
            vec![PaneItem::session(b.clone())]
        );
        state.reconcile_dock_tabs();
        assert_eq!(Pane::new(&state).items().get(), vec![PaneItem::session(b)]);
    });
}

#[test]
fn repeated_dock_reconciliation_does_not_construct_pane_projections() {
    run(|state, a, _| {
        let capture = state
            .capture_tab_drag(PaneItem::session(a.clone()))
            .unwrap();
        let terminal_leaf = state.drop_tab_at(&capture, LeafId(0), Edge::Left).unwrap();
        state.model.update(|m| m.status = Status::Observing);
        state.topology.update(|tree| tree.focus(LeafId(0)));
        state.for_leaf(terminal_leaf.0).primary_surface.set(false);
        let item = PaneItem::terminal(7);
        let workspace = a.workspace;
        state.placements.update(|p| {
            let destination = p
                .destinations
                .entry((workspace.clone(), terminal_leaf))
                .or_default();
            destination.items.push(item.clone());
            destination.selected = Some(item.clone());
        });
        let resource = ResourcePlacementId {
            workspace: workspace.clone(),
            identity: ResourceIdentity::Terminal { binding_request: 7 },
        };
        assert!(
            !state
                .placements
                .with_untracked(|p| p.resources.contains_key(&resource))
        );

        let (owner, ()) = create_root(|| ());
        let before = Pane::constructions();
        owner.run(|| {
            for _ in 0..1_000 {
                state.reconcile_dock_tabs();
            }
        });
        owner.dispose();

        state.placements.with_untracked(|p| {
            assert_eq!(p.resources.get(&resource), Some(&terminal_leaf));
            let destination = &p.destinations[&(workspace, terminal_leaf)];
            assert_eq!(destination.selected.as_ref(), Some(&item));
            assert_eq!(
                destination.items.iter().filter(|tab| *tab == &item).count(),
                1
            );
        });
        assert_eq!(
            state.topology.with_untracked(|tree| tree.active()),
            LeafId(0)
        );
        assert_eq!(Pane::constructions() - before, 0);
    });
}

#[test]
fn stable_dock_reconciliation_preserves_placements_until_a_receipt_changes() {
    run(|state, a, _| {
        state.model.update(|m| m.status = Status::Observing);
        state.reconcile_dock_tabs();
        let selected = Pane::snapshot_selection(&state);
        state.placements.with_untracked(|before| {
            for _ in 0..1_000 {
                state.reconcile_dock_tabs();
            }
            assert!(
                state
                    .placements
                    .with_untracked(|after| std::ptr::eq(before, after))
            );
        });

        let request = state.model.with_untracked(|m| m.request);
        state.model.update(|m| {
            m.sessions
                .iter_mut()
                .find(|row| row.key == a)
                .unwrap()
                .revision = 2;
        });
        state.reconcile_dock_tabs();
        state.placements.with_untracked(|p| {
            let receipt = |revision| ResourcePlacementId {
                workspace: a.workspace.clone(),
                identity: ResourceIdentity::Session {
                    authority_request: request,
                    key: a.clone(),
                    service: None,
                    incarnation: Some(1),
                    generation: Some(1),
                    revision,
                },
            };
            assert!(!p.resources.contains_key(&receipt(1)));
            assert_eq!(p.resources.get(&receipt(2)), Some(&LeafId(0)));
        });
        assert_eq!(Pane::snapshot_selection(&state), selected);
    });
}

#[test]
fn unsupported_saved_payload_does_not_mutate_live_dock() {
    run(|state, a, _| {
        let before = state.dock_snapshot(&a.workspace);
        let mut invalid = before.clone();
        let LayoutNode::Leaf { tabs, .. } = &mut invalid.root else {
            unreachable!()
        };
        tabs.push(encode_panel_snapshot(
            &WorkspacePanelPayload::SubagentsBrowser,
        ));
        assert!(state.restore_dock(&a.workspace, &invalid).is_err());
        assert_eq!(state.dock_snapshot(&a.workspace), before);
    });
}

#[test]
fn unknown_saved_kind_is_dropped_and_the_known_tabs_restore() {
    use octarium_domain::workspace::{PanelSnapshot, PanelSnapshotInfo};
    run(|state, a, _| {
        let workspace = a.workspace.clone();
        let mut saved = state.dock_snapshot(&workspace);
        let LayoutNode::Leaf { tabs, selected, .. } = &mut saved.root else {
            unreachable!()
        };
        let originals = tabs.len();
        tabs.push(PanelSnapshot {
            panel_name: "future".into(),
            children: Vec::new(),
            info: PanelSnapshotInfo::Panel(serde_json::json!({"kind": "future-widget"})),
        });
        *selected = Some(originals);
        state.restore_dock(&workspace, &saved).unwrap();
        let restored = state.dock_snapshot(&workspace);
        let LayoutNode::Leaf { tabs, selected, .. } = &restored.root else {
            unreachable!()
        };
        assert_eq!(tabs.len(), originals);
        // The drop removes the selection; the leaf falls back to its first tab.
        assert_eq!(*selected, Some(0));
    });
}
