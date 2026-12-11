use octarium_api::ServiceId;
use octarium_domain::workspace::WorkspacePanelPayload;

use crate::nsh::window::feature_states;
use crate::nsh::window::persistence::*;
use crate::nsh::window::tab_ext::TabExt;

fn cold_state() -> ViewState {
    let state = ViewState::fixture_unavailable();
    crate::nsh::window::states::mount_test_window(&state);
    state
}

#[test]
fn git_tab_restores_from_disk_in_its_selected_split() {
    use octarium_ui_git::{reader::GitScope, view::git::tiled::GitTile};

    tests::run(|warm, session, _| {
        let dir = tempfile::tempdir().unwrap();
        let workspace = session.workspace;
        let scope = |request| GitScope {
            workspace: workspace.clone(),
            request,
            incarnation: 1,
        };
        let git = octarium_ui_git::kernel::item(
            GitTile {
                scope: scope(1),
                target: None,
            }
            .into(),
        );
        assert!(warm.open_tab(git.clone()));
        let capture = warm.capture_tab_drag(git.clone()).unwrap();
        let split = warm
            .drop_tab_at(
                &capture,
                LeafId(0),
                octarium_ui_window::dock::tiling::Edge::Right,
            )
            .unwrap();
        {
            let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();
            ContentLayout::read(&store, &workspace)
                .commit(
                    &mut WorkspaceController::default(),
                    &store,
                    &warm.dock_snapshot(&workspace),
                )
                .unwrap();
            assert!(matches!(
                store.flush(Duration::from_secs(5)),
                octarium_ui_store::FlushOutcome::Durable { .. }
            ));
        }
        let cold = cold_state();
        cold.model.update(|model| {
            model.status = Status::Observing;
            model.connected = true;
            model.selected = Some(workspace.clone());
            model.request = 7;
        });
        feature_states()
            .git()
            .expect("git state")
            .set_scope_for_test(Some(scope(7)));
        let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();
        Retained::default()
            .restore_observed(&cold, &store, &workspace, 7)
            .unwrap();
        assert_eq!(cold.topology.with_untracked(Tiling::active), split);
        assert!(
            Pane::new(&cold.for_leaf(split.0))
                .selected()
                .get_untracked()
                .is_some_and(|item| item.kind() == "git")
        );
    });
}

#[test]
fn git_tab_restores_only_in_its_saved_workspace_on_return() {
    use octarium_ui_git::reader::GitScope;

    tests::run(|state, session, _| {
        let dir = tempfile::tempdir().unwrap();
        let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();
        let workspace = session.workspace;
        let other = WorkspaceKey {
            backend: workspace.backend.clone(),
            workspace: octarium_domain::workspace::WorkspaceId::parse("other").unwrap(),
        };
        let mut retained = Retained::default();
        let observe = |workspace: &WorkspaceKey, request| {
            state.clear_leaf_selections();
            state.model.update(|model| {
                model.selected = Some(workspace.clone());
                model.request = request;
            });
            feature_states()
                .git()
                .expect("git state")
                .set_scope_for_test(None);
        };
        observe(&workspace, 1);
        retained
            .restore_observed(&state, &store, &workspace, 1)
            .unwrap();
        let git = octarium_ui_git::kernel::item(octarium_ui_git::view::git::tab::GitTab::Graph(
            workspace.clone(),
        ));
        assert!(state.open_tab(git.clone()));
        let layout = retained.snapshot(&state, &workspace).unwrap();
        retained.saves.checkpoint(layout, Instant::now());
        retained.capture(&store).unwrap();

        observe(&other, 2);
        retained
            .restore_observed(&state, &store, &other, 2)
            .unwrap();
        assert!(
            Pane::new(&state)
                .items()
                .get_untracked()
                .iter()
                .all(|tab| tab.as_git().is_none())
        );

        observe(&workspace, 3);
        retained
            .restore_observed(&state, &store, &workspace, 3)
            .unwrap();
        let selected = Pane::new(&state).selected().get_untracked().unwrap();
        assert_eq!(selected, git);
        let scope = GitScope {
            workspace,
            request: 3,
            incarnation: 2,
        };
        feature_states()
            .git()
            .expect("git state")
            .set_scope_for_test(Some(scope.clone()));
        assert_eq!(
            selected.as_git().unwrap().tile(&scope).unwrap().scope,
            scope
        );
    });
}

#[test]
fn browser_restores_from_disk_and_can_be_dragged_before_selection() {
    use octarium_domain::workspace::BrowserTabId;
    use octarium_ui_window::dock::tiling::Edge;

    tests::run(|warm, session, _| {
        let dir = tempfile::tempdir().unwrap();
        let workspace = session.workspace;
        let id = BrowserTabId::new();
        let browser = octarium_ui_browser::tab::BrowserTab::item(id.clone());
        assert!(warm.open_tab(browser.clone()));
        let saved = warm.dock_snapshot(&workspace);
        {
            let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();
            ContentLayout::read(&store, &workspace)
                .commit(&mut WorkspaceController::default(), &store, &saved)
                .unwrap();
            assert!(matches!(
                store.flush(Duration::from_secs(5)),
                octarium_ui_store::FlushOutcome::Durable { .. }
            ));
        }
        let cold = cold_state();
        cold.model.update(|m| {
            m.status = Status::Observing;
            m.connected = true;
            m.selected = Some(workspace.clone());
            m.request = 7;
        });
        let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();
        Retained::default()
            .restore_observed(&cold, &store, &workspace, 7)
            .unwrap();
        let capture = cold
            .capture_tab_drag(browser.clone())
            .expect("restored browser is draggable");
        let target = cold.drop_tab_at(&capture, LeafId(0), Edge::Right).unwrap();
        assert_eq!(
            Pane::new(&cold.for_leaf(target.0))
                .selected()
                .get_untracked(),
            Some(browser.clone())
        );
        Pane::new(&cold.for_leaf(target.0)).close(&browser);
        assert!(cold.capture_tab_drag(browser).is_none());
    });
}

#[test]
fn closing_browser_only_pane_does_not_close_other_panes() {
    use octarium_domain::workspace::BrowserTabId;
    use octarium_ui_window::dock::tiling::Edge;

    tests::run(|state, a, _| {
        let browser = octarium_ui_browser::tab::BrowserTab::item(BrowserTabId::new());
        assert!(state.open_tab(browser.clone()));
        let drag = state.capture_tab_drag(browser.clone()).unwrap();
        let right = state.drop_tab_at(&drag, LeafId(0), Edge::Right).unwrap();
        Pane::new(&state.for_leaf(right.0)).close_leaf();
        assert_eq!(
            state.topology.with_untracked(Tiling::leaves),
            vec![LeafId(0)]
        );
        assert!(
            Pane::new(&state.for_leaf(0))
                .items()
                .get_untracked()
                .contains(&octarium_ui_sessions::window::identity::item(&a))
        );
        assert!(state.capture_tab_drag(browser).is_none());
    });
}

#[test]
fn closing_last_browser_tab_collapses_its_split_and_focuses_the_surviving_pane() {
    use octarium_domain::workspace::BrowserTabId;
    use octarium_ui_window::dock::tiling::Edge;

    tests::run(|state, a, _| {
        let browser = octarium_ui_browser::tab::BrowserTab::item(BrowserTabId::new());
        assert!(state.open_tab(browser.clone()));
        let drag = state.capture_tab_drag(browser.clone()).unwrap();
        let right = state.drop_tab_at(&drag, LeafId(0), Edge::Right).unwrap();
        state.for_leaf(right.0).activate();
        assert_eq!(state.topology.with_untracked(Tiling::active), right);

        Pane::new(&state.for_leaf(right.0)).close(&browser);

        assert_eq!(
            state.topology.with_untracked(Tiling::leaves),
            vec![LeafId(0)]
        );
        assert_eq!(state.topology.with_untracked(Tiling::active), LeafId(0));
        assert!(
            Pane::new(&state.for_leaf(0))
                .items()
                .get_untracked()
                .contains(&octarium_ui_sessions::window::identity::item(&a))
        );
        assert!(state.capture_tab_drag(browser).is_none());
    });
}

#[test]
fn startup_waits_for_saved_backends_live_registry_even_with_matching_ids() {
    use crate::runtime::snapshot::{DaemonEndpointSummary, DaemonRow, WorkspaceRow};
    use octarium_api::BackendId;

    tests::run(|state, a, _| {
        let saved = a.workspace;
        let other = WorkspaceKey {
            backend: BackendId::parse("other-backend").unwrap(),
            workspace: saved.workspace.clone(),
        };
        let row = |key: WorkspaceKey| WorkspaceRow {
            key,
            title: "Same name".into(),
            project: "/project".into(),
            checkout: None,
            project_id: octarium_domain::workspace::ProjectId::from_persisted_path(
                std::path::Path::new("/project"),
            )
            .unwrap(),
            naming: None,
        };
        let host = |key: &WorkspaceKey, connected, workspaces| DaemonRow {
            id: None,
            key: key.backend.as_str().into(),
            label: key.backend.as_str().into(),
            primary: key == &other,
            endpoint: DaemonEndpointSummary::Unix {
                socket: Default::default(),
            },
            service: Some(ServiceId {
                backend: key.backend.clone(),
                epoch: 1,
            }),
            hostname: None,
            verified_backend: Some(key.backend.clone()),
            connecting: false,
            connected,
            connect_supported: true,
            member_feed: Default::default(),
            link_health: None,
            reconnect: Default::default(),
            error: None,
            registry_version: None,
            projects: vec![],
            workspaces,
        };
        let mut model = state.model.get_untracked();
        model.workspaces = vec![row(other.clone())];
        model.daemons = vec![host(&other, true, model.workspaces.clone())];
        assert_eq!(startup_workspace_present(&model, &saved), None);
        model
            .daemons
            .push(host(&saved, false, vec![row(saved.clone())]));
        assert_eq!(startup_workspace_present(&model, &saved), None);
        model.daemons[1].connected = true;
        assert_eq!(startup_workspace_present(&model, &saved), Some(true));
        model.daemons[1].workspaces.clear();
        assert_eq!(startup_workspace_present(&model, &saved), Some(false));
    });
}

#[test]
fn accepted_workspace_restores_terminal_free_dock_without_terminal_authority() {
    use nsh_core::{ApproxTextEngine, Core, Points, Size, element::Root};

    #[component]
    fn RestoreProbe() -> impl IntoElement {
        let directory = tempfile::tempdir().unwrap();
        let store =
            ClientStore::open_on(directory.path(), crate::async_runtime::runtime()).unwrap();
        let state = cold_state();
        let workspace = WorkspaceKey {
            backend: octarium_api::BackendId::parse("dock-restore").unwrap(),
            workspace: octarium_domain::workspace::WorkspaceId::parse("observed").unwrap(),
        };
        let mut saved = topology::snapshot(&Tiling::default());
        let LayoutNode::Leaf { tabs, selected, .. } = &mut saved.root else {
            unreachable!()
        };
        tabs.push(encode_panel_snapshot(&WorkspacePanelPayload::Browser {
            id: octarium_domain::workspace::BrowserTabId::new(),
            url: Some(
                octarium_domain::workspace::BrowserUrl::parse("https://example.com").unwrap(),
            ),
        }));
        *selected = Some(0);
        ContentLayout::read(&store, &workspace)
            .commit(&mut WorkspaceController::default(), &store, &saved)
            .unwrap();
        state.install_local_topology(None, store);
        cleanup(move || drop(directory));
        assert!(state.connection.is_none());
        let mut model = state.model.get_untracked();
        model.request = 7;
        model.selected = Some(workspace.clone());
        model.connected = true;
        model.status = Status::Observing;
        state.publish_accepted_model(model.clone());
        assert_ne!(state.dock_snapshot(&workspace).root, saved.root);
        model.service = Some(ServiceId {
            backend: workspace.backend.clone(),
            epoch: 17,
        });
        state.publish_accepted_model(model);
        assert_eq!(state.dock_snapshot(&workspace).root, saved.root);
        view()
    }

    let mut core = Core::new(ApproxTextEngine, Size::new(Points(900.0), Points(700.0)));
    core.mount_root(&Root::new::<RestoreProbe>(|| ()));
    core.commit().unwrap();
}

#[test]
fn accepted_workspace_restores_both_selected_leaves_once_per_request() {
    tests::run(|state, a, b| {
        let directory = tempfile::tempdir().unwrap();
        let store =
            ClientStore::open_on(directory.path(), crate::async_runtime::runtime()).unwrap();
        let workspace = a.workspace.clone();
        let drag = state
            .capture_tab_drag(octarium_ui_sessions::window::identity::item(&a.clone()))
            .unwrap();
        let right = state
            .drop_tab_at(
                &drag,
                LeafId(0),
                octarium_ui_window::dock::tiling::Edge::Right,
            )
            .unwrap();
        let saved = state.dock_snapshot(&workspace);
        ContentLayout::read(&store, &workspace)
            .commit(&mut WorkspaceController::default(), &store, &saved)
            .unwrap();
        state.clear_leaf_selections();
        let _ = state.presentation.set(store.clone());
        state.topology.set(Tiling::default());
        state.stage_workspace_frame(&workspace);
        assert!(state.topology.get_untracked().contains(right));
        assert_eq!(
            state.for_leaf(right.0).selected.get_untracked(),
            None,
            "frame staging must not adopt the session"
        );
        let mut retained = Retained::default();
        retained
            .restore_observed(&state, &store, &workspace, 7)
            .unwrap();
        assert_eq!(state.for_leaf(0).selected.get_untracked(), Some(b));
        assert_eq!(
            state.for_leaf(right.0).selected.get_untracked(),
            Some(a.clone())
        );

        state.clear_leaf_selections();
        retained
            .restore_observed(&state, &store, &workspace, 7)
            .unwrap();
        assert_eq!(state.for_leaf(right.0).selected.get_untracked(), None);
        retained
            .restore_observed(&state, &store, &workspace, 8)
            .unwrap();
        assert_eq!(state.for_leaf(right.0).selected.get_untracked(), Some(a));
    });
}

#[test]
fn cold_restore_requests_only_selected_tabs_until_a_background_tab_is_picked() {
    tests::run(|warm, a, b| {
        let workspace = a.workspace.clone();
        let mut row = octarium_ui_sessions::store::rows(
            feature_states().sessions_store().expect("sessions store"),
        )[0]
        .clone();
        row.key.session = octarium_domain::SessionId::new("third");
        let c = row.key.clone();
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| store.rows.push(row));
        }
        warm.active().select_session(c.clone());
        let drag = warm
            .capture_tab_drag(octarium_ui_sessions::window::identity::item(&c.clone()))
            .unwrap();
        let right = warm
            .drop_tab_at(
                &drag,
                LeafId(0),
                octarium_ui_window::dock::tiling::Edge::Right,
            )
            .unwrap();
        let saved = warm.dock_snapshot(&workspace);
        // The warm window still owns this thread's feature states here; capture
        // its row before the cold window replaces them.
        let a_row = octarium_ui_sessions::store::rows(
            feature_states().sessions_store().expect("sessions store"),
        )
        .into_iter()
        .find(|r| r.key == a)
        .unwrap();

        let cold = cold_state();
        let service = ServiceId {
            backend: workspace.backend.clone(),
            epoch: 42,
        };
        cold.model.update(|m| {
            m.status = Status::Observing;
            m.connected = true;
            m.selected = Some(workspace.clone());
            m.request = 7;
            m.service = Some(service.clone());
        });
        cold.restore_dock(&workspace, &saved).unwrap();
        let requests = || {
            let mut sent = Vec::new();
            let rows = octarium_ui_sessions::store::rows(
                feature_states().sessions_store().expect("sessions store"),
            );
            cold.model.with_untracked(|model| {
                cold.placements.with_untracked(|placements| {
                    cold.request_selected_session_restores(
                        model,
                        &workspace,
                        &cold.topology.with_untracked(Tiling::leaves),
                        placements,
                        &rows,
                        |action| {
                            assert_eq!(action.request, 7);
                            assert_eq!(action.service, &service);
                            sent.push(action.key.clone());
                        },
                    );
                });
            });
            sent.sort_by(|a, b| a.session.0.cmp(&b.session.0));
            sent
        };
        assert_eq!(requests(), vec![b.clone(), c.clone()]);
        assert_eq!(cold.dock_snapshot(&workspace), saved);
        assert!(cold.session_hosts().is_empty());

        let left = cold.for_leaf(0);
        let pane = Pane::new(&left);
        let picked = octarium_ui_sessions::window::identity::item(&a.clone());
        feature_states().files().window().composing.set(true);
        pane.select(picked.clone());
        feature_states().files().window().composing.set(false);
        assert_eq!(requests(), vec![b.clone(), c.clone()]);
        cold.model.update(|m| m.connected = false);
        pane.select(picked.clone());
        assert_eq!(
            pane.selected().get(),
            Some(octarium_ui_sessions::window::identity::item(&b.clone()))
        );
        assert!(requests().is_empty());
        cold.model.update(|m| m.connected = true);

        // Simulate row-less publications while the requested open is pending.
        cold.clear_leaf_selections();
        assert_eq!(cold.dock_snapshot(&workspace), saved);
        assert_eq!(cold.topology.with_untracked(Tiling::active), right);
        pane.select(picked.clone());
        assert_eq!(pane.selected().get(), Some(picked.clone()));
        assert_eq!(requests(), vec![a.clone(), c.clone()]);
        assert!(left.selected.get_untracked().is_none());
        assert_eq!(
            left.session_transition(),
            Some(octarium_i18n::message::MessageId::SessionReadingLoading)
        );
        assert!(
            cold.placements.with_untracked(|p| p.resources.is_empty()),
            "a pending open owns no resource: {:?}",
            cold.placements.with_untracked(|p| p
                .resources
                .keys()
                .map(|resource| (
                    resource.resource.kind.to_string(),
                    resource.resource.key.clone()
                ))
                .collect::<Vec<_>>())
        );

        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| store.rows.push(a_row));
        }
        cold.reconcile_dock_tabs();
        assert_eq!(requests(), vec![c]);
        assert_eq!(pane.selected().get(), Some(picked));
        assert_eq!(left.selected_host().unwrap().id.key, a);
        assert_eq!(cold.topology.with_untracked(Tiling::active), LeafId(0));
    });
}

#[test]
fn cold_restore_projects_background_tab_metadata_without_a_session_row() {
    use octarium_ui_theme::brand::agent_mark;

    use crate::nsh::ui::dock::tabs::session_tab_presentation;
    use octarium_ui_sessions::window::tab::SessionTabSnapshot;

    tests::run(|warm, background, foreground| {
        let dir = tempfile::tempdir().unwrap();
        let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();
        let workspace = &background.workspace;
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.session_tabs.insert(
                    background.clone(),
                    SessionTabSnapshot {
                        settings_agent: Some("pi".into()),
                        ..Default::default()
                    },
                );
            });
        }
        let mut retained = Retained::default();
        let live_row = octarium_ui_sessions::store::rows(
            feature_states().sessions_store().expect("sessions store"),
        )[0]
        .clone();
        let warm_layout = warm.dock_snapshot(workspace);
        ContentLayout::read(&store, workspace)
            .commit(&mut WorkspaceController::default(), &store, &warm_layout)
            .unwrap();
        assert!(matches!(
            store.flush(Duration::from_secs(5)),
            octarium_ui_store::FlushOutcome::Durable { .. }
        ));
        drop(store);
        let store = ClientStore::open_on(dir.path(), crate::async_runtime::runtime()).unwrap();
        let cold = cold_state();
        cold.model
            .update(|model| model.selected = Some(workspace.clone()));
        retained
            .restore_observed(&cold, &store, workspace, 7)
            .unwrap();
        assert_eq!(
            Pane::new(&cold.for_leaf(0)).selected().get_untracked(),
            Some(octarium_ui_sessions::window::identity::item(&foreground))
        );
        assert!(cold.session_hosts().is_empty());
        assert_eq!(
            session_tab_presentation(&cold, &background),
            ("a".into(), agent_mark("pi"), false)
        );
        // A partial cold-open publication must not erase the saved title or agent.
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                let mut partial = live_row.clone();
                partial.title = "Untitled session".into();
                store.rows.push(partial);
                store.session_tabs.insert(
                    background.clone(),
                    SessionTabSnapshot {
                        settings_agent: None,
                        history_loading: true,
                        ..Default::default()
                    },
                );
            });
        }
        assert_eq!(
            session_tab_presentation(&cold, &background),
            ("a".into(), agent_mark("pi"), true)
        );

        // Once real metadata arrives, it replaces both saved display fields.
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows[0].title = "New title".into();
                store.session_tabs.insert(
                    background.clone(),
                    SessionTabSnapshot {
                        settings_agent: Some("codex".into()),
                        ..Default::default()
                    },
                );
            });
        }
        assert_eq!(
            session_tab_presentation(&cold, &background),
            ("New title".into(), agent_mark("codex"), true)
        );
        let refreshed = retained.snapshot(&cold, workspace).unwrap();
        assert_eq!(warm_layout.root, refreshed.root, "only metadata changed");
        assert_ne!(warm_layout.session_tab_labels, refreshed.session_tab_labels);
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store.rows.clear();
                store.session_tabs.clear();
            });
        }
        assert_eq!(
            session_tab_presentation(&cold, &background),
            ("New title".into(), agent_mark("codex"), false)
        );
    });
}

#[test]
fn daemon_cold_dock_leaves_background_history_unopened_until_selection() {
    use std::{thread, time::Duration};

    use octarium_api::{Command, CommandResult, ErrorCode, Query, QueryResult, RequestPoll};

    use crate::nsh::window::tests::{mount_session_round_trip, run};

    struct Daemon(Option<crate::LocalDaemon>);
    impl Drop for Daemon {
        fn drop(&mut self) {
            if let Some(daemon) = self.0.take() {
                daemon.shutdown();
            }
        }
    }

    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py");
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let socket = dir.path().join("daemon.sock");
    let data = dir.path().join("data");
    let root = dir.path().join("project");
    let sessions = dir.path().join("sessions");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&sessions).unwrap();
    let root = root.canonicalize().unwrap();
    for name in ["foreground", "background"] {
        let header = serde_json::json!({"type":"session","version":3,"id":name,"cwd":root});
        let entry = serde_json::json!({"type":"message","id":"first","parentId":null,
            "message":{"role":"user","content":name}});
        std::fs::write(
            sessions.join(format!("{name}.jsonl")),
            format!("{header}\n{entry}\n"),
        )
        .unwrap();
    }
    let start = || {
        Daemon(Some(
            crate::LocalDaemon::start_with_environment(
                &program,
                &socket,
                &data,
                Some(&sessions),
                "restore-probe",
                "test",
                &[("HOME", dir.path().to_str().unwrap())],
            )
            .unwrap(),
        ))
    };
    let timeout = Duration::from_secs(10);
    let (workspace, foreground, background) = {
        let daemon = start();
        let control = daemon.0.as_ref().unwrap().control();
        control
            .register_project(&root, "Restore probe", None)
            .unwrap();
        let workspace = control
            .register_workspace(octarium_wire::catalog::WireWorkspaceDefinition {
                id: "restore-probe".into(),
                project: octarium_wire::ids::WirePath::from_path(&root).unwrap(),
                checkout: None,
                name: "Restore probe".into(),
                sessions: vec![],
            })
            .unwrap()
            .workspace
            .to_api()
            .unwrap();
        let warm = control.open_workspace_key(workspace.clone()).unwrap();
        let backend = warm.backend();
        // Bind exact Pi files without enumerating other installed catalogs.
        let open = |name: &str| {
            let key = SessionKey {
                workspace: workspace.clone(),
                session: octarium_domain::SessionId::new(name),
            };
            let result = backend
                .command(Command::OpenSessionAt {
                    session: key.clone(),
                    source: octarium_api::commands::SessionOpenSource::SavedFile(
                        sessions
                            .join(format!("{name}.jsonl"))
                            .canonicalize()
                            .unwrap(),
                    ),
                    workspace_root: root.clone(),
                })
                .unwrap()
                .wait_timeout(timeout)
                .unwrap();
            assert!(
                matches!(result, RequestPoll::Ready(Ok(CommandResult::SessionOpened(ref opened))) if opened == &key),
                "{result:?}"
            );
            key
        };
        let foreground = open("foreground");
        let background = open("background");
        (workspace, foreground, background)
    };

    let daemon = start();
    let client = dir.path().join("client");
    let store = ClientStore::open_on(&client, crate::async_runtime::runtime()).unwrap();
    let mut layout = topology::snapshot(&Tiling::default());
    let LayoutNode::Leaf { tabs, selected, .. } = &mut layout.root else {
        unreachable!()
    };
    for key in [&background, &foreground] {
        tabs.push(encode_panel_snapshot(&WorkspacePanelPayload::Session(
            key.session.clone(),
        )));
    }
    *selected = Some(1);
    ContentLayout::read(&store, &workspace)
        .commit(&mut WorkspaceController::default(), &store, &layout)
        .unwrap();
    drop(store);
    let (mut core, driver) = mount_session_round_trip(socket, client);
    let wait = |core: &mut _,
                ready: fn(&ViewState, Option<&SessionKey>) -> bool,
                key: Option<SessionKey>| {
        let deadline = Instant::now() + timeout;
        loop {
            let key = key.clone();
            let (settled, status) = run(core, driver, move |state| {
                batch(|| state.poll_connection());
                let settled = ready(&state, key.as_ref());
                state
                    .model
                    .with_untracked(|m| (settled, (m.status.clone(), m.error.clone())))
            });
            if settled {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "restore did not settle: {status:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
    };
    let has_row = |_state: &ViewState, key: Option<&SessionKey>| match key {
        Some(key) => feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default()
            .iter()
            .any(|row| &row.key == key),
        None => false,
    };
    wait(
        &mut core,
        |state, _| state.model.with_untracked(|m| m.connected),
        None,
    );
    let workspace_to_select = workspace.clone();
    run(&mut core, driver, move |state| {
        state.select_workspace(workspace_to_select)
    });
    wait(&mut core, has_row, Some(foreground));
    let observed_workspace = workspace.clone();
    let restored = run(&mut core, driver, move |state| {
        state.dock_snapshot(&observed_workspace)
    });
    assert_eq!(restored.root, layout.root);
    let observer = daemon
        .0
        .as_ref()
        .unwrap()
        .control()
        .open_workspace_key(workspace)
        .unwrap();
    let query_background = || {
        observer
            .backend()
            .query(Query::Session {
                session: background.clone(),
            })
            .unwrap()
            .wait_timeout(timeout)
            .unwrap()
    };
    let result = query_background();
    assert!(
        matches!(result, RequestPoll::Ready(Err(ref e)) if e.code == ErrorCode::NotOpen),
        "{result:?}"
    );

    let picked = background.clone();
    run(&mut core, driver, move |state| {
        Pane::new(&state.for_leaf(0)).select(octarium_ui_sessions::window::identity::item(&picked));
    });
    wait(&mut core, has_row, Some(background.clone()));
    let deadline = Instant::now() + timeout;
    loop {
        let result = query_background();
        let RequestPoll::Ready(Ok(QueryResult::Session(row))) = result else {
            panic!("background restore: {result:?}");
        };
        assert_eq!(row.key, background);
        assert!(
            row.generation.is_none(),
            "restoring history must not start Pi"
        );
        let opening = row.opening.expect("saved file opening");
        assert!(opening.history_error.is_none(), "{opening:?}");
        if !opening.history_loading {
            assert_eq!(row.summary.first_message.as_deref(), Some("background"));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "background history still loading"
        );
        thread::sleep(Duration::from_millis(5));
    }
    run(&mut core, driver, |state| {
        state.connection.as_ref().unwrap().stop()
    });
}

#[test]
fn unacknowledged_native_focus_is_not_replaced_by_pane_fallback() {
    tests::run(|state, selected, _| {
        let focus = LayoutFocus {
            leaf: 0,
            target: FocusTarget::Reading,
        };
        let mut retained = Retained::default();
        let mut layout = retained.snapshot(&state, &selected.workspace).unwrap();
        layout.focus = Some(focus.clone());
        retained
            .publication
            .applied(&selected.workspace, 1, &layout);
        assert_eq!(
            retained
                .snapshot(&state, &selected.workspace)
                .unwrap()
                .focus,
            Some(focus)
        );
        let observed = LayoutFocus {
            leaf: 0,
            target: FocusTarget::Composer,
        };
        state
            .focused_content
            .set(Some((selected.workspace.clone(), observed.clone())));
        assert_eq!(
            retained
                .snapshot(&state, &selected.workspace)
                .unwrap()
                .focus,
            Some(observed)
        );
    });
}

#[test]
fn explicit_closed_history_survives_restore_but_new_sessions_still_append() {
    tests::run(|state, a, b| {
        state.model.update(|m| m.status = Status::Observing);
        state.closed_tabs.update(|closed| {
            closed.push((
                a.workspace.clone(),
                octarium_ui_sessions::window::identity::item(&a.clone()),
            ))
        });
        state.placements.update(|p| {
            for tabs in p.destinations.values_mut() {
                tabs.items.retain(|item| {
                    item != &octarium_ui_sessions::window::identity::item(&a.clone())
                });
                tabs.selected = Some(octarium_ui_sessions::window::identity::item(&b.clone()));
            }
        });
        state.selected.set(Some(b.clone()));
        let saved = state.dock_snapshot(&a.workspace);
        assert_eq!(saved.closed_session_tab_ids, vec![a.session.clone()]);
        state.closed_tabs.set(Vec::new());
        state.restore_dock(&a.workspace, &saved).unwrap();
        state.reconcile_dock_tabs();
        assert_eq!(
            Pane::new(&state).items().get(),
            vec![octarium_ui_sessions::window::identity::item(&b.clone())]
        );
        let mut row = feature_states()
            .sessions_store()
            .map(octarium_ui_sessions::store::rows)
            .unwrap_or_default()[0]
            .clone();
        row.key.session = octarium_domain::SessionId("new-session".into());
        let new_key = row.key.clone();
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| store.rows.push(row));
        }
        state.reconcile_dock_tabs();
        assert_eq!(
            Pane::new(&state).items().get(),
            vec![
                octarium_ui_sessions::window::identity::item(&b),
                octarium_ui_sessions::window::identity::item(&new_key)
            ]
        );
    });
}

#[test]
fn absent_rows_after_restart_are_not_deleted_tabs() {
    tests::run(|state, a, _| {
        let before = Retained::default().snapshot(&state, &a.workspace).unwrap();
        state.model.update(|m| m.status = Status::OpeningWorkspace);
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| store.rows.clear());
        }
        state.reconcile_dock_tabs();
        assert_eq!(state.dock_snapshot(&a.workspace), before);
        state.model.update(|m| m.status = Status::Observing);
        state.reconcile_dock_tabs();
        assert_eq!(state.dock_snapshot(&a.workspace), before);
    });
}

#[test]
fn confirmed_native_absence_removes_only_its_tab_but_read_failure_does_not() {
    tests::run(|state, a, b| {
        // Logical tab cleanup, not a native-editor custody fixture: populate()
        // creates proposals which cannot be adopted without mounted controls.
        state.cleanup_session_hosts();
        feature_states().sessions().hosts.set(Vec::new());
        use octarium_api::{BackendError, ErrorCode, ServiceId, identity::ResourceKey};
        let service = ServiceId {
            backend: a.workspace.backend.clone(),
            epoch: 42,
        };
        state.model.update(|m| {
            m.status = Status::Observing;
            m.service = Some(service);
        });
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                for row in &mut store.rows {
                    row.incarnation = Some(9);
                    row.generation = None;
                    row.state = octarium_domain::RuntimeState::Dormant;
                    let mut error = BackendError::new(ErrorCode::ReadFailed, "source unreadable");
                    error.resource = Some(Box::new(ResourceKey::Session(row.key.clone())));
                    row.history_error = Some(error);
                }
            });
        }
        state.reconcile_dock_tabs();
        assert!(
            Pane::new(&state)
                .items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(&a.clone()))
        );
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                let row = store.rows.iter_mut().find(|row| row.key == a).unwrap();
                row.history_error.as_mut().unwrap().code = ErrorCode::SourceMissing;
            });
        }
        // An empty initial projection is not proof that persisted drafts are empty.
        state.reconcile_dock_tabs();
        assert!(
            Pane::new(&state)
                .items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(&a.clone()))
        );
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                let row = store.rows.iter_mut().find(|row| row.key == a).unwrap();
                row.composer.durable_revision = Some(0);
                row.composer.all_drafts_empty = false; // hidden lane still contains work
            });
        }
        state.reconcile_dock_tabs();
        assert!(
            Pane::new(&state)
                .items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(&a.clone()))
        );
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                let row = store.rows.iter_mut().find(|row| row.key == a).unwrap();
                row.composer.all_drafts_empty = true;
                row.composer.text = "recoverable local draft".into();
            });
        }
        state.reconcile_dock_tabs();
        assert!(
            Pane::new(&state)
                .items()
                .get()
                .contains(&octarium_ui_sessions::window::identity::item(&a.clone()))
        );
        if let Some(signal) = feature_states().sessions_store() {
            signal.update(|store| {
                store
                    .rows
                    .iter_mut()
                    .find(|row| row.key == a)
                    .unwrap()
                    .composer
                    .text
                    .clear();
            });
        }
        state.reconcile_dock_tabs();
        let items = Pane::new(&state).items().get();
        assert!(!items.contains(&octarium_ui_sessions::window::identity::item(&a.clone())));
        assert!(items.contains(&octarium_ui_sessions::window::identity::item(&b)));
        assert!(state.closed_tabs.get().contains(&(
            a.workspace.clone(),
            octarium_ui_sessions::window::identity::item(&a)
        )));
        state.reconcile_dock_tabs();
        assert_eq!(Pane::new(&state).items().get(), items);
    });
}

#[test]
fn cross_leaf_duplicate_does_not_publish_partial_restore() {
    tests::run(|state, a, _| {
        let before = state.dock_snapshot(&a.workspace);
        let mut invalid = before.clone();
        invalid.root = LayoutNode::Split {
            axis: octarium_domain::workspace::LayoutAxis::Horizontal,
            ratio: 0.5,
            first: Box::new(before.root.clone()),
            second: Box::new(LayoutNode::Leaf {
                id: 8,
                tabs: vec![encode_panel_snapshot(&WorkspacePanelPayload::Session(
                    a.session.clone(),
                ))],
                selected: Some(0),
            }),
        };
        assert!(state.restore_dock(&a.workspace, &invalid).is_err());
        assert_eq!(state.dock_snapshot(&a.workspace), before);
    });
}
