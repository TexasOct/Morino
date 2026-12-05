//! Real worker/Unix/daemon failure seam, without mounting a native window.
use std::thread;

use octarium_wire::{catalog::WireWorkspaceDefinition, ids::WirePath};

use super::*;
use crate::LocalDaemon;

mod native_history_pages;

struct DaemonGuard(Option<LocalDaemon>);
impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(daemon) = self.0.take() {
            daemon.shutdown();
        }
    }
}

fn wait_model(connection: &Connection, predicate: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(model) = connection.take() {
            if predicate(&model) {
                return model;
            }
            assert!(
                model.error.is_none(),
                "unexpected worker failure: {:?}",
                model.error
            );
        }
        assert!(Instant::now() < deadline, "worker projection deadline");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn no_connection_even_for_queued_reconnect_before_local_settings_are_applied() {
    let directory = tempfile::Builder::new()
        .prefix("local-gate-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = directory.path().join("d.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let ready = Arc::new(AtomicBool::new(false));
    let connection = Connection::start_in(
        crate::management::LocalProfile::attach(socket),
        directory.path().join("client"),
        ready.clone(),
    )
    .unwrap();
    connection.reconnect().unwrap();
    thread::sleep(Duration::from_millis(40));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    ready.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                connection.stop();
                drop(stream);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "local settings gate did not release"
                );
                thread::sleep(Duration::from_millis(4));
            }
            Err(error) => panic!("{error}"),
        }
    }
}

#[test]
fn archive_and_restore_an_observed_workspace_preserves_explicit_reacquisition() {
    use octarium_store::{
        persistence::{ClientNavigation, ClientPreferenceCoordinator},
        workspaces::dock::WorkspaceSnapshot,
    };

    let (connection, daemon, key, directory) = observed_workspace_fixture();
    let current = wait_model(&connection, |model| model.files.scope.is_some());
    let editor = connection
        .editor(&key)
        .expect("the real editor has attached");
    let control = daemon.0.as_ref().unwrap().control();
    let client = directory.path().join("preferences");
    std::fs::create_dir(&client).unwrap();
    let open =
        || crate::preferences::open_remote_preferences(control, &client, key.backend.clone());
    let preferences = open().unwrap();
    let mut writer = ClientPreferenceCoordinator::new(preferences.clone());
    writer
        .schedule_navigation(ClientNavigation {
            backend_id: key.backend.clone(),
            project_order: vec![],
            workspace_order: vec![key.workspace.clone()],
            active_workspace: Some(key.clone()),
        })
        .unwrap();
    writer.flush(Duration::from_secs(5)).unwrap();
    let original_scope = current.files.scope.clone().unwrap();
    let first_service = current.service.clone();
    let service = current.registry_service.unwrap();
    connection
        .workspace_archive(
            current.request,
            service.clone(),
            Some((key.clone(), current.registry_version.unwrap(), true)),
        )
        .unwrap();
    let archived = wait_model(&connection, |model| {
        model.archive.rows.iter().any(|row| row.id == key.workspace) && model.workspaces.is_empty()
    });
    assert!(archived.selected.is_none());
    assert!(archived.service.is_none());
    assert_eq!(archived.archive.deselected.as_ref(), Some(&key));
    assert!(control.registry_snapshot().unwrap().workspaces.is_empty());
    // A layout checkpoint can reach the writer after the archive RPC commits.
    let root = directory.path().join("project").canonicalize().unwrap();
    let snapshot = WorkspaceSnapshot::for_workspace(key.workspace.clone(), &root);
    writer
        .schedule_workspace_snapshot(snapshot.clone(), vec![])
        .unwrap();
    writer.flush(Duration::from_secs(5)).unwrap();
    let saved = open().unwrap().load_document().unwrap();
    assert_eq!(saved.active_workspace.as_ref(), Some(&key));
    let saved = saved
        .backends
        .iter()
        .find(|b| b.backend_id == key.backend)
        .unwrap();
    assert_eq!(saved.workspace_order, vec![key.workspace.clone()]);
    assert_eq!(saved.snapshots.get(&key.workspace), Some(&snapshot));
    assert!(
        editor
            .open(
                original_scope,
                octarium_domain::workspace::WorkspaceFileId::new("file.txt").unwrap()
            )
            .is_err(),
        "old editor admission stays fenced"
    );

    connection
        .workspace_archive(
            archived.request,
            service,
            Some((key.clone(), archived.archive.version.unwrap(), false)),
        )
        .unwrap();
    let restored = wait_model(&connection, |model| {
        model.workspaces.iter().any(|row| row.key == key)
    });
    assert!(restored.selected.is_none());
    assert!(restored.service.is_none());
    assert!(restored.archive.rows.is_empty());

    let request = connection.select(key.clone()).unwrap();
    let reacquired = wait_model(&connection, |model| {
        model.request == request && model.service.is_some()
    });
    assert_ne!(reacquired.service, first_service);
    assert_eq!(reacquired.selected, Some(key));
    connection.stop();
}

#[test]
fn revisiting_and_archiving_a_workspace_does_not_block_its_same_root_neighbor() {
    let (connection, daemon, key, directory) = observed_workspace_fixture();
    let first = wait_model(&connection, |model| model.service.is_some());
    let other = daemon
        .0
        .as_ref()
        .unwrap()
        .control()
        .register_workspace(WireWorkspaceDefinition {
            id: "same-root".into(),
            project: WirePath::from_path(&directory.path().join("project").canonicalize().unwrap())
                .unwrap(),
            checkout: None,
            name: "Same root".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    connection
        .workspace_archive(first.request, first.registry_service.clone().unwrap(), None)
        .unwrap();
    wait_model(&connection, |model| {
        model.workspaces.iter().any(|row| row.key == other)
    });
    let request = connection.select(other.clone()).unwrap();
    let neighbor = wait_model(&connection, |model| {
        model.request == request && model.service.is_some()
    });
    assert_eq!(neighbor.selected.as_ref(), Some(&other));
    assert_eq!(neighbor.files.scope.as_ref().unwrap().workspace, other);

    let request = connection.select(key.clone()).unwrap();
    let revisited = wait_model(&connection, |model| {
        model.request == request
            && model.service.is_some()
            && model.workspaces.iter().any(|row| row.key == other)
    });
    connection
        .workspace_archive(
            request,
            revisited.registry_service.unwrap(),
            Some((key.clone(), revisited.registry_version.unwrap(), true)),
        )
        .unwrap();
    let archived = wait_model(&connection, |model| {
        model.archive.rows.iter().any(|row| row.id == key.workspace)
    });
    assert!(archived.error.is_none());
    assert!(archived.workspaces.iter().any(|row| row.key == other));
    assert_eq!(revisited.service, first.service);
    assert_ne!(revisited.files.scope, first.files.scope);

    let request = connection.select(other.clone()).unwrap();
    let reopened = wait_model(&connection, |model| {
        model.request == request && model.service.is_some()
    });
    assert_eq!(reopened.selected, Some(other));
    assert_eq!(reopened.service, neighbor.service);
    connection.stop();
}

#[test]
fn link_loss_retains_model_and_selection_for_link_recovery() {
    let (connection, mut daemon, key, _directory) = observed_workspace_fixture();
    let observed = wait_model(&connection, |model| model.service.is_some());
    let request = observed.request;
    assert_eq!(observed.selected.as_ref(), Some(&key));
    assert!(observed.registry_service.is_some());
    assert!(observed.sessions.is_empty());

    // Stop only this fixture, never the user's daemon or a discovered process.
    daemon.0.take().unwrap().shutdown();
    let failed = wait_model(&connection, |model| {
        model.status == Status::ObservationUnavailable
    });
    assert_eq!(failed.request, request);
    assert_eq!(failed.selected.as_ref(), Some(&key));
    assert!(!failed.connected);
    assert!(failed.error.is_some());
    // A transport loss revokes authority, not the retained workspace identity
    // or its readings. The exact service is kept until the new observation
    // proves a same-epoch or stale-epoch reconnect.
    assert!(failed.service.is_some());
    assert!(failed.registry_service.is_some());
    assert!(failed.registry_request.is_some());
    assert!(!failed.sessions_reset);
    assert!(failed.history.is_empty());
    assert!(connection.terminals.lock().unwrap().current(&key).is_none());
    assert!(connection.terminal.lock().unwrap().is_none());
    connection.stop();
}

#[test]
fn link_loss_reconnects_and_reacquires_the_same_workspace() {
    let (connection, mut daemon, key, directory) = observed_workspace_fixture();
    let observed = wait_model(&connection, |model| model.service.is_some());
    let request = observed.request;
    assert_eq!(observed.selected.as_ref(), Some(&key));
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let socket = directory.path().join("d.sock");
    let data = directory.path().join("data");
    daemon.0.take().unwrap().shutdown();
    let failed = wait_model(&connection, |model| {
        model.status == Status::ObservationUnavailable
    });
    assert!(failed.error.is_some());
    assert_eq!(failed.selected.as_ref(), Some(&key));
    // The same endpoint and data root restore the same service generation.
    let _restarted = DaemonGuard(Some(
        LocalDaemon::start(program, &socket, &data, None, "worker-test", "test").unwrap(),
    ));
    let recovered = wait_model(&connection, |model| {
        model.connected && model.service.is_some() && model.selected.as_ref() == Some(&key)
    });
    assert_eq!(recovered.request, request);
    assert!(recovered.error.is_none());
    connection.stop();
}

#[test]
fn link_loss_keeps_open_session_messages_until_recovery_begins() {
    use octarium_api::commands::SessionOpenSource;

    let (connection, mut daemon, workspace, directory) = observed_workspace_fixture();
    wait_model(&connection, |model| model.service.is_some());
    let control = daemon.0.as_ref().unwrap().control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let session_key = SessionKey {
        workspace: workspace.clone(),
        session: octarium_domain::SessionId::new("retained-session"),
    };
    let saved = root.join("retained.jsonl");
    let header = serde_json::json!({
        "type": "session",
        "version": 3,
        "id": session_key.session.0,
        "cwd": root,
    });
    let message = serde_json::json!({
        "type": "message",
        "id": "m1",
        "parentId": null,
        "message": {"role": "user", "content": "Keep this message across a link loss"},
    });
    std::fs::write(&saved, format!("{header}\n{message}\n")).unwrap();
    let remote = control.open_workspace_key(workspace.clone()).unwrap();
    let open = remote
        .backend()
        .command(Command::OpenSessionAt {
            session: session_key.clone(),
            source: SessionOpenSource::SavedFile(saved),
            workspace_root: root,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match open.try_poll() {
            Ok(RequestPoll::Ready(result)) => {
                result.unwrap();
                break;
            }
            Err(error) if error.code != octarium_api::ErrorCode::Busy => panic!("poll: {error:?}"),
            _ => {
                assert!(Instant::now() < deadline, "open receipt");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
    // Re-select with the exact session hint so acquisition opens its detail
    // stream in the same publication, as the UI restores a split pane.
    let request = connection
        .select_with_hints(workspace.clone(), vec![session_key.clone()])
        .unwrap();
    let loaded = wait_model(&connection, |model| {
        model.request == request
            && model.service.is_some()
            && model
                .sessions
                .iter()
                .any(|row| row.key == session_key && !row.transcript.is_empty())
    });
    assert!(loaded.history.contains_key(&session_key));
    let _directory = directory;
    daemon.0.take().unwrap().shutdown();
    let failed = wait_model(&connection, |model| {
        model.status == Status::ObservationUnavailable
    });
    let retained = failed
        .sessions
        .iter()
        .find(|row| row.key == session_key)
        .expect("retained session row");
    assert!(!retained.transcript.is_empty());
    assert_eq!(failed.request, request);
    assert_eq!(failed.selected.as_ref(), Some(&workspace));
    // Auto-reconnect and the post-reconnect merge are covered by their own
    // focused tests. This test owns the user-visible invariant: a link loss
    // must not blank the open transcript before recovery begins.
    connection.stop();
}

#[test]
fn visible_excerpt_precedes_live_detail_on_return_and_client_restart() {
    excerpt_on_return_and_restart(false, false);
}

#[test]
fn following_excerpt_does_not_pause_on_return_or_client_restart() {
    excerpt_on_return_and_restart(true, false);
}

#[test]
fn saved_pi_title_and_bookmark_survive_daemon_restart() {
    excerpt_on_return_and_restart(false, true);
}

fn excerpt_on_return_and_restart(following: bool, deep_restart: bool) {
    use octarium_api::commands::SessionOpenSource;
    use octarium_ui_message::navigation::{
        Navigation, NavigationIntent, PublishedProjection, ViewportAnchor, ViewportSample,
    };

    let (connection, daemon, workspace, directory) = observed_workspace_fixture();
    wait_model(&connection, |model| model.service.is_some());
    let control = daemon.0.as_ref().unwrap().control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let key = SessionKey {
        workspace: workspace.clone(),
        session: octarium_domain::SessionId::new("cached-reading"),
    };
    let second = control
        .register_workspace(WireWorkspaceDefinition {
            id: "worker-other".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Other".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let saved = root.join("session.jsonl");
    let header = serde_json::json!({"type":"session","version":3,"id":key.session.0,"cwd":root});
    let message = serde_json::json!({"type":"message","id":"origin","parentId":null,"message":{"role":"user","content":"Last visible committed message"}});
    std::fs::write(&saved, format!("{header}\n{message}\n")).unwrap();
    let remote = control.open_workspace_key(workspace.clone()).unwrap();
    let verify = |source: &octarium_api::snapshots::ViewportSource| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match remote.verify_viewport_source(&key, source) {
                Ok(current) => break current,
                Err(crate::RemoteError::Operation(error))
                    if error.code == octarium_api::ErrorCode::Busy && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(error) => panic!("read-only verification failed: {error:?}"),
            }
        }
    };
    let request = remote
        .backend()
        .command(Command::OpenSessionAt {
            session: key.clone(),
            source: SessionOpenSource::SavedFile(saved.clone()),
            workspace_root: root.clone(),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match request.try_poll() {
            Ok(RequestPoll::Ready(result)) => {
                result.unwrap();
                break;
            }
            Err(error) if error.code != octarium_api::ErrorCode::Busy => panic!("poll: {error:?}"),
            // Brief contention while polling the same receipt is not a new Open.
            _ => {
                assert!(Instant::now() < deadline, "open receipt");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    let control_model = wait_model(&connection, |model| {
        model.sessions.iter().any(|row| row.key == key)
    });
    let visible = |connection: &Connection, model: &Snapshot| {
        connection.set_reading_demand(
            model.request,
            model.service.clone(),
            HashSet::from([key.clone()]),
            None,
        );
    };
    visible(&connection, &control_model);
    let mut live = wait_model(&connection, |model| {
        model
            .sessions
            .iter()
            .any(|row| row.key == key && !row.transcript.is_empty())
    });
    let client_dir = directory.path().join("client");
    let deadline = Instant::now() + Duration::from_secs(10);
    // The saved-open read index can publish again after the first nonempty
    // detail. Model a fresh measurement, not a retry of an invalidated proof.
    let proof = (1..)
        .find_map(|sequence| {
            if let Some(next) = connection.take() {
                live = next;
            }
            let row = live.sessions.iter().find(|row| row.key == key).unwrap();
            if !following && live.history[&key].navigation.following {
                connection
                    .sessions()
                    .navigate_messages(
                        live.request,
                        key.clone(),
                        NavigationIntent {
                            namespace: row.reading_namespace,
                            sequence,
                            action: Navigation::Follow(false),
                        },
                    )
                    .unwrap();
                thread::sleep(Duration::from_millis(20));
                return None;
            }
            connection
                .sessions()
                .navigate_messages(
                    live.request,
                    key.clone(),
                    NavigationIntent {
                        namespace: row.reading_namespace,
                        sequence,
                        action: Navigation::Viewport {
                            sample: ViewportSample {
                                anchor: ViewportAnchor {
                                    row: row.transcript[0].id,
                                    intra: 2.0,
                                },
                                visible: vec![row.transcript[0].id],
                                following,
                            },
                            projection: PublishedProjection::new(&row.transcript),
                            measured_at: Instant::now(),
                        },
                    },
                )
                .unwrap();
            if let Some(entry) = viewport_cache::Cache::open_bookmarks(client_dir.clone()).get(&key)
                && (following || entry.capture.bookmark.is_some())
                && verify(&entry.source)
            {
                return Some(entry.source.clone());
            }
            assert!(
                Instant::now() < deadline,
                "no current committed viewport was saved"
            );
            thread::sleep(Duration::from_millis(20));
            None
        })
        .unwrap();
    if deep_restart {
        use octarium_api::commands::CommandResult;

        let title = "A durable user title";
        let rename = remote
            .backend()
            .command(Command::SetSessionTitle {
                session: key.clone(),
                name: Some(title.into()),
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match rename.try_poll() {
                Ok(RequestPoll::Ready(Ok(CommandResult::Applied { .. }))) => break,
                Ok(RequestPoll::Ready(result)) => panic!("expected applied rename, got {result:?}"),
                Err(error) if error.code != octarium_api::ErrorCode::Busy => panic!("{error:?}"),
                _ => {
                    assert!(Instant::now() < deadline, "rename receipt");
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }

        connection.stop();
        drop(connection);
        drop(remote);
        drop(daemon);
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&saved)
            .unwrap();
        let mut parent = "origin".to_owned();
        for i in 1..=360 {
            let id = format!("msg-{i}");
            writeln!(file, "{}", serde_json::json!({"type":"message","id":id,"parentId":parent,"message":{"role":"user","content":format!("Later message {i}")}})).unwrap();
            parent = id;
        }
        drop(file);
        let socket = directory.path().join("d.sock");
        let new_daemon = DaemonGuard(Some(
            LocalDaemon::start(
                std::env::var_os("OCTARIUM_TEST_DAEMON").unwrap(),
                &socket,
                directory.path().join("data"),
                None,
                "worker-test",
                "test",
            )
            .unwrap(),
        ));
        let new_remote = new_daemon
            .0
            .as_ref()
            .unwrap()
            .control()
            .open_workspace_key(workspace.clone())
            .unwrap();
        let open = new_remote
            .backend()
            .command(Command::OpenSessionAt {
                session: key.clone(),
                source: SessionOpenSource::SavedFile(saved),
                workspace_root: root,
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match open.try_poll() {
                Ok(RequestPoll::Ready(result)) => {
                    result.unwrap();
                    break;
                }
                Err(error) if error.code != octarium_api::ErrorCode::Busy => panic!("{error:?}"),
                _ => {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
        let restarted = Connection::start_isolated(socket, client_dir).unwrap();
        wait_model(&restarted, |m| m.connected);
        let request = restarted.select(workspace.clone()).unwrap();
        let ready = wait_model(&restarted, |m| {
            m.request == request && m.sessions.iter().any(|row| row.key == key)
        });
        visible(&restarted, &ready);
        let first = wait_model(&restarted, |m| {
            m.history.contains_key(&key)
                && m.sessions
                    .iter()
                    .any(|row| row.key == key && !row.transcript.is_empty())
        });
        assert!(first.viewport_previews.is_empty());
        let row = first.sessions.iter().find(|row| row.key == key).unwrap();
        assert_eq!(row.title, title, "reopened session lost its user title");
        let reading = &first.history[&key];
        // The saved position is 360 entries behind the live window. A restore
        // never reads history to reach it: the pane opens on the live reading
        // instead of parking on a position it cannot prove against it.
        assert!(
            reading.navigation.following && reading.navigation.anchor.is_none(),
            "a windowed restart must open at the live reading: {:?}",
            reading.navigation
        );
        assert_eq!(reading.status.pages, 0);
        assert!(!row.transcript.is_empty(), "the live window is painted");
        return;
    }
    if !following {
        let target = viewport_cache::Cache::open_bookmarks(client_dir.clone())
            .get(&key)
            .unwrap()
            .capture
            .bookmark
            .clone()
            .expect("durable capture");
        // This probe bypasses the production pager to check strict hit/miss
        // semantics. Transient registry contention is neither a hit nor a miss.
        let lookup = |target: octarium_api::MessageKey| {
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut pending = None;
            loop {
                assert!(Instant::now() < deadline, "strict lookup deadline");
                if pending.is_none() {
                    match remote
                        .backend()
                        .query(octarium_api::Query::SessionHistoryAround {
                            target: target.clone(),
                        }) {
                        Ok(request) => pending = Some(request),
                        Err(e) if e.code == octarium_api::ErrorCode::Busy => (),
                        Err(e) => break Err(e),
                    }
                }
                if let Some(request) = &pending {
                    match request.try_poll() {
                        Ok(RequestPoll::Ready(Err(e)))
                            if e.code == octarium_api::ErrorCode::Busy =>
                        {
                            pending = None
                        }
                        Ok(RequestPoll::Ready(result)) => break result,
                        Err(e) if e.code != octarium_api::ErrorCode::Busy => panic!("{e:?}"),
                        _ => (), // Retain the original pending/contended receipt.
                    }
                }
                thread::sleep(Duration::from_millis(25));
            }
        };
        let octarium_api::QueryResult::SessionHistoryPage(page) = lookup(target.clone()).unwrap()
        else {
            panic!("expected page")
        };
        assert!(
            page.entries
                .iter()
                .any(|e| e.meta.id.as_ref() == Some(&target.entry_id))
        );
        let mut missing = target.clone();
        missing.entry_id = "nonexistent".into();
        assert_eq!(
            lookup(missing).unwrap_err().code,
            octarium_api::ErrorCode::NotFound
        );
        let mut stale = target;
        stale.source_epoch += 1;
        assert_eq!(
            lookup(stale).unwrap_err().code,
            octarium_api::ErrorCode::HistoryResetRequired
        );
    }
    let other = connection.select(second.clone()).unwrap();
    wait_model(&connection, |model| {
        model.request == other && model.service.is_some()
    });

    let check_return = |connection: &Connection| {
        let request = connection.select(workspace.clone()).unwrap();
        let accepted = wait_model(connection, |model| {
            model.request == request && model.service.is_some()
        });
        assert!(accepted.viewport_previews.is_empty());
        assert_eq!(accepted.service.as_ref(), Some(&proof.service));
        assert!(verify(&proof), "publication changed across selection");
        visible(connection, &accepted);
        let first = wait_model(connection, |model| {
            model.history.contains_key(&key) || model.viewport_previews.contains_key(&key)
        });
        if let Some(preview) = first.viewport_previews.get(&key) {
            assert!(
                !first.history.contains_key(&key),
                "preview and history cannot coexist"
            );
            assert_eq!(
                preview.entry.capture.rows[0].blocks[0].text.as_ref(),
                "Last visible committed message"
            );
            assert!(
                first
                    .sessions
                    .iter()
                    .find(|row| row.key == key)
                    .unwrap()
                    .transcript
                    .is_empty()
            );
            assert!(connection.preview_is_current(first.request, &key, preview));
            preview.mounted.store(true, Ordering::Release);
            let live = wait_model(connection, |model| model.history.contains_key(&key));
            assert!(live.viewport_previews.is_empty());
            assert_eq!(preview.entry.capture.following, Some(following));
            if following {
                assert!(live.history[&key].navigation.following);
                assert!(!live.viewport_handoffs.contains_key(&key));
                return;
            }
            let handoff = &live.viewport_handoffs[&key];
            assert_eq!(handoff.since, preview.since);
            assert_eq!(handoff.anchor.intra, 2.0);
            assert_eq!(
                handoff.anchor.row,
                live.sessions
                    .iter()
                    .find(|row| row.key == key)
                    .unwrap()
                    .transcript[0]
                    .id
            );
        } else {
            // Live detail arrived before preview verification/mount finished:
            // live rows appear immediately without waiting behind the preview gate.
            assert!(first.history.contains_key(&key));
            assert!(first.viewport_previews.is_empty());
            let nav = first.history[&key].navigation;
            assert_eq!(nav.following, following);
            if !following {
                assert_eq!(nav.anchor.unwrap().intra, 2.0);
            }
        }
    };
    check_return(&connection);
    connection.stop();
    drop(connection);
    let restarted =
        Connection::start_isolated(directory.path().join("d.sock"), client_dir).unwrap();
    wait_model(&restarted, |model| model.status == Status::SelectWorkspace);
    check_return(&restarted);

    // A changed daemon publication must not expose the old cached text, even
    // though the workspace, session, client directory and history still exist.
    let rename = remote
        .backend()
        .command(Command::SetSessionTitle {
            session: key.clone(),
            name: Some("New title after capture".into()),
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match rename.try_poll() {
            Ok(RequestPoll::Ready(result)) => {
                result.unwrap();
                break;
            }
            Err(error) if error.code != octarium_api::ErrorCode::Busy => panic!("poll: {error:?}"),
            _ => (),
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!verify(&proof));
    let request = restarted.select(second).unwrap();
    wait_model(&restarted, |model| {
        model.request == request && model.service.is_some()
    });
    let request = restarted.select(workspace.clone()).unwrap();
    let accepted = wait_model(&restarted, |model| {
        model.request == request && model.service.is_some()
    });
    visible(&restarted, &accepted);
    let first = wait_model(&restarted, |model| {
        model.viewport_previews.contains_key(&key) || model.history.contains_key(&key)
    });
    assert!(first.viewport_previews.is_empty());
    assert!(first.viewport_handoffs.is_empty());
    let nav = first.history[&key].navigation;
    assert_eq!(
        nav.following, following,
        "revalidated live position, without using stale preview text"
    );
    if !following {
        assert_eq!(nav.anchor.unwrap().intra, 2.0);
    }
}

#[test]
fn returning_workspace_displays_git_cache_before_live_demand() {
    let (client, daemon, key, directory) = registered_workspace_fixture(|root| {
        assert!(
            std::process::Command::new("git")
                .args(["init", "-b", "main"])
                .current_dir(root)
                .output()
                .unwrap()
                .status
                .success()
        );
        std::fs::write(root.join("cached.txt"), "change").unwrap();
    });
    let same_root = directory.path().join("project").canonicalize().unwrap();
    let neighbor = daemon
        .0
        .as_ref()
        .unwrap()
        .control()
        .register_workspace(WireWorkspaceDefinition {
            id: "worker-git-cache-neighbor".into(),
            project: WirePath::from_path(&same_root).unwrap(),
            checkout: None,
            name: "Neighbor".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let select = |key| {
        let request = client.select(key).unwrap();
        wait_model(&client, |model| {
            model.request == request && model.status == Status::Observing
        })
    };
    let first = select(key.clone());
    client.set_git_demand(first.request, first.service);
    let live = wait_model(&client, |model| model.git.status().is_some());
    assert_eq!(live.git.status().unwrap().paths.len(), 1);
    assert!(select(neighbor).git.displayed_status().is_none());

    // No demand has been issued for the returning request, so a live Git
    // baseline cannot account for the status on its first observed frame.
    let returned = select(key);
    assert!(returned.git.status().is_none());
    assert_eq!(returned.git.displayed_status(), live.git.status());
    client.set_git_demand(returned.request, returned.service);
    let fresh = wait_model(&client, |model| model.git.status().is_some());
    assert!(fresh.git.cached_overview.is_none());
}

#[test]
fn git_overview_drives_visible_clients_without_fetching_history() {
    let (client, _daemon, key, directory) = observed_workspace_fixture();
    let root = directory.path().join("project");
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    std::fs::write(root.join("tracked.txt"), "base\n").unwrap();
    git(&["add", "tracked.txt"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "--no-gpg-sign",
        "-m",
        "initial",
    ]);
    let ready = |client: &Connection| wait_model(client, |m| m.git.scope.is_some());
    let a = ready(&client);
    let other = Connection::start_isolated(
        directory.path().join("d.sock"),
        directory.path().join("other"),
    )
    .unwrap();
    wait_model(&other, |m| m.status == Status::SelectWorkspace);
    other.select(key.clone()).unwrap();
    let b = ready(&other);
    for model in [&a, &b] {
        assert!(model.git.overview.is_none() && !model.git.overview_pending);
        assert!(model.git.snapshot.is_none() && !model.git.loading);
    }
    client.set_git_demand(a.request, a.service.clone());
    other.set_git_demand(b.request, b.service.clone());
    let expect_branch = |client: &Connection, branch: &str| {
        let model = wait_model(client, |m| {
            !matches!(
                m.git.presence,
                octarium_ui_git::reader::GitPresence::Unknown
            ) && m
                .git
                .overview
                .as_ref()
                .and_then(|o| o.status())
                .is_some_and(|s| s.head.branch.as_deref() == Some(branch))
        });
        assert!(
            matches!(
                model.git.presence,
                octarium_ui_git::reader::GitPresence::Repository
            ),
            "{:?}",
            model.git.diagnostic
        );
        assert!(model.git.snapshot.is_none() && !model.git.loading);
    };
    expect_branch(&client, "main");
    expect_branch(&other, "main");
    git(&["switch", "-c", "next"]);
    expect_branch(&client, "next");
    expect_branch(&other, "next");
    client.set_git_demand(a.request, None);
    wait_model(&client, |m| {
        m.git.overview.is_none() && !m.git.overview_pending
    });
    std::fs::write(root.join("unpushed.txt"), "worktree only").unwrap();
    let model = wait_model(&other, |m| {
        m.git
            .overview
            .as_ref()
            .and_then(|o| o.status())
            .is_some_and(|s| !s.paths.is_empty())
    });
    assert!(
        matches!(
            model.git.presence,
            octarium_ui_git::reader::GitPresence::Repository
        ),
        "{:?}",
        model.git.diagnostic
    );
    assert!(model.git.snapshot.is_none());
    client.set_git_demand(a.request, a.service);
    expect_branch(&client, "next");

    // The overview did not load any commits; the explicit history action can
    // still fetch them from the already acquired workspace.
    other
        .git_intent(GitIntent {
            scope: model.git.scope.unwrap(),
            generation: model.git.generation,
            action: octarium_ui_git::reader::GitAction::Observe,
        })
        .unwrap();
    let history = wait_model(&other, |m| {
        m.git.error.is_some() || m.git.snapshot.is_some()
    });
    assert!(history.git.error.is_none(), "{:?}", history.git.error);
    let snapshot = history.git.snapshot.unwrap();
    assert_eq!(snapshot.value.log.len(), 1);
    assert_eq!(snapshot.value.log[0].subject, "initial");

    // Graph history is a negotiated operation on the same leased daemon lane,
    // but must never populate or replace the right drawer's HEAD history.
    use octarium_api::git::{GitCommitTarget, GitDiffContent, GitGraphFilter, GitGraphQuery};
    use octarium_ui_git::reader::GitAction;
    std::fs::write(root.join("tracked.txt"), "  base  \n").unwrap();
    git(&["add", "tracked.txt"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "--no-gpg-sign",
        "-m",
        "graph-only",
        "-m",
        "Graph body",
    ]);
    let filter = GitGraphFilter {
        branch: Some("refs/heads/next".into()),
        ..Default::default()
    };
    let graph_page = |generation, cursor| {
        other
            .git_intent(GitIntent {
                scope: history.git.scope.clone().unwrap(),
                generation,
                action: GitAction::Graph(GitGraphQuery {
                    limit: 1,
                    filter: filter.clone(),
                    cursor,
                    topology: false,
                }),
            })
            .unwrap();
        let model = wait_model(&other, |m| m.git.generation > generation && !m.git.loading);
        assert!(
            model.git.graph_error.is_none(),
            "{:?}",
            model.git.graph_error
        );
        model.git
    };
    let first = graph_page(history.git.generation, None);
    let page = first.graph.unwrap();
    assert_eq!(page.value.commits[0].subject, "graph-only");
    assert!(page.value.next.is_some());
    let second = graph_page(first.generation, page.value.next.clone());
    let page = second.graph.unwrap();
    assert_eq!(
        page.value
            .commits
            .iter()
            .map(|c| c.subject.as_str())
            .collect::<Vec<_>>(),
        ["graph-only", "initial"]
    );
    assert!(page.value.next.is_none());
    assert_eq!(second.snapshot.unwrap(), snapshot);
    let target = GitCommitTarget {
        service: page.service.clone(),
        workspace: page.workspace.clone(),
        repository: page.repository.clone(),
        commit: page.value.commits[0].clone(),
        range_base: None,
    };
    assert!(!snapshot.value.log.contains(&target.commit));
    other
        .git_intent(GitIntent {
            scope: second.scope.unwrap(),
            generation: second.generation,
            action: GitAction::Changes(target.clone()),
        })
        .unwrap();
    let detail = wait_model(&other, |m| {
        m.git.generation > second.generation && !m.git.loading
    });
    assert!(detail.git.error.is_none(), "{:?}", detail.git.error);
    let changes = detail.git.changes.as_ref().unwrap();
    assert_eq!(changes.commit, target.commit);
    assert_eq!(changes.body, "Graph body");
    assert_eq!(changes.author_email, "fixture@example.test");
    assert_eq!(changes.lines[0].unwrap().added, 1);
    let submit = |view: &octarium_ui_git::reader::GitView, action| {
        other
            .git_intent(GitIntent {
                scope: view.scope.clone().unwrap(),
                generation: view.generation,
                action,
            })
            .unwrap();
        let model = wait_model(&other, |m| {
            m.git.generation > view.generation && !m.git.loading
        });
        assert!(model.git.error.is_none(), "{:?}", model.git.error);
        model.git
    };
    let topology = submit(
        &detail.git,
        GitAction::Graph(GitGraphQuery {
            limit: 1,
            filter: GitGraphFilter::default(),
            cursor: None,
            topology: true,
        }),
    );
    let node = topology
        .topology
        .as_ref()
        .unwrap()
        .value
        .nodes
        .iter()
        .find(|node| node.branch.reference == "refs/heads/next")
        .unwrap();
    let range = GitCommitTarget {
        range_base: Some(node.base.as_ref().unwrap().oid.clone()),
        ..target
    };
    let manifest = submit(&topology, GitAction::Changes(range.clone()));
    let file = manifest.changes.as_ref().unwrap().files[0].clone();
    let mut view = manifest;
    for ignore in [false, true, false] {
        view = submit(&view, GitAction::Diff(range.clone(), file.clone(), ignore));
        let diff = view.diff.as_ref().unwrap();
        assert_eq!(diff.base, range.range_base);
        assert_eq!(diff.file, file);
        assert_eq!(view.diff_ignores_whitespace, ignore);
        assert!(
            matches!(&diff.content, GitDiffContent::Sides { patch, .. } if patch.contains("@@") != ignore)
        );
    }
    assert_eq!(view.snapshot.as_ref().unwrap(), &snapshot);

    // The drawer follows HEAD, but the tile still owns an independently
    // observed immutable comparison on next after HEAD moves back to main.
    git(&["switch", "main"]);
    wait_model(&other, |m| {
        m.git.status().and_then(|s| s.head.branch.as_deref()) == Some("main")
    });
    for action in [
        GitAction::Log(octarium_ui_git::reader::GitLogPage::Latest(1)),
        GitAction::Observe,
    ] {
        let reloaded = submit(&view, action);
        assert!(
            !reloaded
                .snapshot
                .as_ref()
                .unwrap()
                .value
                .log
                .contains(&range.commit)
        );
        assert_eq!(reloaded.target, view.target);
        assert_eq!(reloaded.changes, view.changes);
        assert_eq!(reloaded.diff, view.diff);
        view = reloaded;
    }

    let accepted = view.graph.as_ref().unwrap();
    let rejected = other.git_intent(GitIntent {
        scope: view.scope.clone().unwrap(),
        generation: view.generation,
        action: GitAction::Graph(GitGraphQuery {
            limit: 1,
            filter: GitGraphFilter {
                branch: Some("refs/heads/does-not-exist".into()),
                ..Default::default()
            },
            cursor: None,
            topology: false,
        }),
    });
    assert!(rejected.is_ok());
    let failed = wait_model(&other, |m| m.git.graph_error.is_some());
    assert_eq!(failed.git.graph.as_ref(), Some(accepted));
    assert_eq!(failed.git.graph_filter.as_ref(), Some(&filter));
    other.set_git_demand(b.request, None);
    let hidden = wait_model(&other, |m| {
        m.git.overview.is_none() && !m.git.overview_pending
    });
    assert_eq!(hidden.git.graph.as_ref(), Some(accepted));
    assert_eq!(hidden.git.topology, view.topology);
    other.set_git_demand(b.request, b.service.clone());
    let shown = wait_model(&other, |m| m.git.overview.is_some());
    assert_eq!(shown.git.graph.as_ref(), Some(accepted));
    assert_eq!(shown.git.topology, view.topology);

    // A third connection can't attach to the pooled source by supplying the
    // public workspace and service identities. Once authorized, its old
    // subscription must not survive release and reacquisition of that lease.
    let control =
        ClientControl::connect_socket(directory.path().join("d.sock"), "git-third", "test")
            .unwrap();
    let lane = control.client();
    let service = b.service.unwrap();
    let mut denied = lane.observe_git_overview(&service, key.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match denied.poll() {
            Err(octarium_client_ipc::request::RequestError::Operation(error))
                if error.code == ErrorCode::Denied =>
            {
                break;
            }
            Ok(None) => {}
            result => panic!("unleased overview wasn't denied: {result:?}"),
        }
        assert!(Instant::now() < deadline, "unleased overview wasn't denied");
        thread::sleep(Duration::from_millis(10));
    }
    drop(denied);
    let wire_key = (&key).into();
    assert_eq!(lane.acquire_workspace(&wire_key).unwrap(), service);
    let mut old = lane.observe_git_overview(&service, key.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while old.poll().unwrap().is_none() {
        assert!(Instant::now() < deadline, "leased overview did not open");
        thread::sleep(Duration::from_millis(10));
    }
    lane.release_workspace(&wire_key).unwrap();
    assert_eq!(lane.acquire_workspace(&wire_key).unwrap(), service);
    git(&["switch", "-c", "after-release"]);
    expect_branch(&client, "after-release");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match old.poll() {
            Err(octarium_client_ipc::request::RequestError::Closed(reason))
                if reason.contains("lease ended") =>
            {
                break;
            }
            Ok(None) => {}
            result => panic!("old Git overview survived lease replacement: {result:?}"),
        }
        assert!(
            Instant::now() < deadline,
            "old Git overview did not terminate"
        );
        thread::sleep(Duration::from_millis(10));
    }
    std::fs::rename(root.join(".git"), directory.path().join("removed-git")).unwrap();
    let lost = wait_model(&other, |m| {
        matches!(m.git.presence, GitPresence::Failed | GitPresence::Absent)
    });
    assert!(lost.git.generation > shown.git.generation);
    assert!(lost.git.graph.is_none());
    assert!(lost.git.topology.is_none());
    assert!(lost.git.changes.is_none());
    assert!(lost.git.diff.is_none());
    assert!(!lost.git.knows_commit(&range));
}

fn observed_workspace_fixture() -> (Connection, DaemonGuard, WorkspaceKey, tempfile::TempDir) {
    let fixture = registered_workspace_fixture(|_| {});
    fixture.0.select(fixture.2.clone()).unwrap();
    fixture
}

fn registered_workspace_fixture(
    prepare: impl FnOnce(&std::path::Path),
) -> (Connection, DaemonGuard, WorkspaceKey, tempfile::TempDir) {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("worker-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    prepare(&root);
    let socket = directory.path().join("d.sock");
    let daemon = DaemonGuard(Some(
        LocalDaemon::start(
            program,
            &socket,
            directory.path().join("data"),
            None,
            "worker-test",
            "test",
        )
        .unwrap(),
    ));
    let control = daemon.0.as_ref().unwrap().control();
    control.register_project(&root, "Worker", None).unwrap();
    let key = control
        .register_workspace(WireWorkspaceDefinition {
            id: "worker-test".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Worker".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let connection = Connection::start_isolated(socket, directory.path().join("client")).unwrap();
    wait_model(&connection, |model| {
        model.connected && model.status == Status::SelectWorkspace
    });
    (connection, daemon, key, directory)
}

#[test]
fn prewarmed_detail_can_seed_reading_before_window_demand() {
    use octarium_api::commands::SessionOpenSource;
    use octarium_domain::SessionId;

    let (_connection, daemon, workspace, directory) = registered_workspace_fixture(|_| {});
    let control = daemon.0.as_ref().unwrap().control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let file = root.join("prewarmed.jsonl");
    let header = serde_json::json!({"type":"session","version":3,"id":"prewarmed","cwd":root});
    let message = serde_json::json!({"type":"message","id":"first","parentId":null,"message":{"role":"user","content":"Prewarmed workspace message"}});
    std::fs::write(&file, format!("{header}\n{message}\n")).unwrap();
    let session = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("prewarmed"),
    };
    let owner = control.open_workspace_key(workspace.clone()).unwrap();
    let result = owner
        .backend()
        .command(Command::OpenSessionAt {
            session: session.clone(),
            source: SessionOpenSource::SavedFile(file),
            workspace_root: root,
        })
        .unwrap()
        .wait_timeout(Duration::from_secs(10))
        .unwrap();
    assert!(matches!(
        result,
        RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
    ));

    let reader = control.open_workspace_key(workspace).unwrap();
    let mut observation =
        Observation::subscribe(reader).unwrap_or_else(|_| panic!("prewarm observation failed"));
    let deadline = Instant::now() + Duration::from_secs(10);
    let (_, mut inbox) = mailbox::channel();
    let mut warm = session::details::WarmReadings::default();
    loop {
        observation.sessions.poll();
        observation.poll_prewarm_details(std::slice::from_ref(&session), std::task::Waker::noop());
        if observation.prewarm_details_ready(std::slice::from_ref(&session)) {
            observation.admit_prewarmed_details(
                std::slice::from_ref(&session),
                &mut inbox,
                &mut warm,
            );
            if inbox.reading_available(&session) && !inbox.initial_history_loading(&session) {
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "prewarm did not seed the reading"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn editor_recovers_file_draft_from_a_preexisting_session() {
    use octarium_api::commands::SessionOpenSource;
    use octarium_domain::{SessionId, workspace::WorkspaceFileId};
    use octarium_store::persistence::{
        DraftScope, DraftSourceState, FileDraft, FilesClientPersistence,
    };

    let (connection, daemon, workspace, directory) = registered_workspace_fixture(|_| {});
    let control = daemon.0.as_ref().unwrap().control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let saved = root.join("existing.jsonl");
    let header = serde_json::json!({"type":"session","version":3,"id":"existing","cwd":root});
    std::fs::write(&saved, format!("{header}\n")).unwrap();
    let session = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("existing"),
    };
    let lane = control.open_workspace_key(workspace.clone()).unwrap();
    let request = lane
        .backend()
        .command(Command::OpenSessionAt {
            session: session.clone(),
            source: SessionOpenSource::SavedFile(saved),
            workspace_root: root,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match request.try_poll() {
            Ok(RequestPoll::Ready(result)) => {
                result.unwrap();
                break;
            }
            Err(error) if error.code != octarium_api::ErrorCode::Busy => panic!("{error:?}"),
            _ => {}
        }
        assert!(
            Instant::now() < deadline,
            "preexisting session did not open"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let preferences = crate::preferences::open_remote_preferences(
        control,
        &directory.path().join("client"),
        workspace.backend.clone(),
    )
    .unwrap();
    let drafts = preferences.file_drafts(DraftScope::for_session(
        workspace.backend.clone(),
        workspace.workspace.clone(),
        session.session.clone(),
    ));
    let file = WorkspaceFileId::new("existing-draft.txt").unwrap();
    drafts
        .store_file(
            &octarium_api::identity::FileKey {
                workspace: workspace.clone(),
                file: file.clone(),
            },
            FileDraft {
                workspace_id: workspace.workspace.clone(),
                session_id: Some(session.session),
                file_id: file.clone(),
                revision: 1,
                text: "retained from existing session".into(),
                baseline_text: None,
                baseline_fingerprint: None,
                line_ending: octarium_store::files::LineEnding::Lf,
                source_state: DraftSourceState::Deleted,
            },
        )
        .unwrap();
    connection.select(workspace.clone()).unwrap();
    wait_model(&connection, |model| model.files.scope.is_some());
    let editor = connection.editor(&workspace).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let view = editor.view();
        assert!(view.error.is_none(), "editor error: {:?}", view.error);
        if view.documents.iter().any(|doc| {
            doc.file == file && doc.text == "retained from existing session" && doc.dirty
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "session-owned draft was not restored"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn editor_recovers_file_draft_without_an_owning_session() {
    use octarium_domain::workspace::WorkspaceFileId;
    use octarium_store::persistence::{DraftScope, FilesClientPersistence};
    use octarium_ui_files::editor::{EditorAction, EditorIntent};

    let (connection, daemon, key, directory) = registered_workspace_fixture(|root| {
        std::fs::write(root.join("draft.txt"), "on disk").unwrap();
    });
    let editor_for = |connection: &Connection| {
        connection.select(key.clone()).unwrap();
        let model = wait_model(connection, |model| model.files.scope.is_some());
        assert!(model.sessions.is_empty());
        (connection.editor(&key).unwrap(), model.files.scope.unwrap())
    };
    let wait = |condition: &mut dyn FnMut() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "file draft did not settle");
            thread::sleep(Duration::from_millis(10));
        }
    };
    let file = WorkspaceFileId::new("draft.txt").unwrap();
    let (editor, scope) = editor_for(&connection);
    editor.open(scope, file.clone()).unwrap();
    wait(&mut || editor.view().documents.iter().any(|doc| doc.loaded));
    let incarnation = editor.view().documents[0].incarnation;
    editor
        .edit(file.clone(), incarnation, "unsaved changes".into())
        .unwrap();

    let client_dir = directory.path().join("client");
    let preferences = crate::preferences::open_remote_preferences(
        daemon.0.as_ref().unwrap().control(),
        &client_dir,
        key.backend.clone(),
    )
    .unwrap();
    let drafts =
        preferences.file_drafts(DraftScope::new(key.backend.clone(), key.workspace.clone()));
    let file_key = octarium_api::identity::FileKey {
        workspace: key.clone(),
        file: file.clone(),
    };
    wait(&mut || {
        drafts
            .load_file(&file_key)
            .unwrap()
            .is_some_and(|draft| draft.text == "unsaved changes")
    });
    drop(editor);
    drop(connection);

    let reopened = Connection::start_isolated(directory.path().join("d.sock"), client_dir).unwrap();
    wait_model(&reopened, |model| {
        model.connected && model.status == Status::SelectWorkspace
    });
    let (editor, scope) = editor_for(&reopened);
    wait(&mut || {
        editor
            .view()
            .documents
            .iter()
            .any(|doc| doc.loaded && doc.dirty && doc.text == "unsaved changes")
    });
    editor
        .submit(EditorIntent {
            scope,
            file,
            incarnation: editor.view().documents[0].incarnation,
            action: EditorAction::Save,
        })
        .unwrap();
    wait(&mut || {
        !editor.view().documents[0].dirty && drafts.load_file(&file_key).unwrap().is_none()
    });
    assert_eq!(
        std::fs::read_to_string(directory.path().join("project/draft.txt")).unwrap(),
        "unsaved changes"
    );
}

#[test]
fn deleting_project_removes_active_and_archived_workspaces_without_deleting_files() {
    let (connection, daemon, active, directory) = registered_workspace_fixture(|_| {});
    let control = daemon.0.as_ref().unwrap().control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let marker = root.join("keep.txt");
    std::fs::write(&marker, b"keep me").unwrap();
    let archived = control
        .register_workspace(WireWorkspaceDefinition {
            id: "archived-member".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Archived member".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let service = control.daemon_service_id().unwrap();
    let client = control.control_client().unwrap();
    let version = control.registry_snapshot().unwrap().version.unwrap();
    client
        .set_workspace_archived(&service, &archived, version, true)
        .unwrap();
    connection.select(active.clone()).unwrap();
    let snapshot = control.registry_snapshot().unwrap();
    let project = snapshot.projects[0].id.clone();
    let version = snapshot.version.unwrap();
    let model = wait_model(&connection, |model| {
        model.matches_registry(model.request, &service)
            && model.selected.as_ref() == Some(&active)
            && model.status == Status::Observing
    });
    connection
        .remove_project(super::archive::RemoveProject {
            request: model.request,
            service: service.clone(),
            project: project.clone(),
            version,
        })
        .unwrap();
    let removed = wait_model(&connection, |model| {
        model.error.is_some() || model.projects.is_empty()
    });
    assert!(removed.error.is_none(), "{:?}", removed.error);
    assert!(removed.projects.is_empty());
    assert!(removed.workspaces.is_empty());
    assert!(removed.selected.is_none());
    let snapshot = control.registry_snapshot().unwrap();
    assert!(snapshot.projects.is_empty());
    assert!(snapshot.workspaces.is_empty());
    assert!(client.workspace_archives().unwrap().1.is_empty());
    control
        .register_project(&root, "Worker again", None)
        .unwrap();
    let restored = control.registry_snapshot().unwrap();
    assert_eq!(restored.projects[0].id, project);
    assert!(restored.workspaces.is_empty());
    assert!(client.workspace_archives().unwrap().1.is_empty());
    assert_eq!(std::fs::read(marker).unwrap(), b"keep me");
    connection.stop();
}

#[test]
fn draft_worktree_real_daemon_uses_isolated_root_and_preserves_source_checkout() {
    use super::workspace::worktree::Source;

    fn git(root: &std::path::Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    let (connection, daemon, key, directory) = registered_workspace_fixture(|root| {
        git(root, &["init", "-b", "trunk"]);
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "seed",
            ],
        );
        git(root, &["branch", "spare"]);
        std::fs::write(root.join("untouched.txt"), b"untracked source file").unwrap();
    });
    let root = directory.path().join("project").canonicalize().unwrap();
    let client = directory.path().join("client");
    // Simulate a profile whose presentation and bookmark storage have never
    // initialized the app data path. Registry access must not depend on them.
    if client.exists() {
        std::fs::remove_dir_all(&client).unwrap();
    }
    let control = daemon.0.as_ref().unwrap().control();
    let service = control.daemon_service_id().unwrap();
    let model = wait_model(&connection, |m| {
        m.workspaces.iter().any(|row| row.key == key)
            && m.daemons
                .iter()
                .any(|row| row.connected && row.service.as_ref() == Some(&service))
    });
    assert!(model.selected.is_none());
    let source = Source {
        request: model.request,
        service: service.clone(),
        project: model
            .workspaces
            .iter()
            .find(|row| row.key == key)
            .unwrap()
            .project_id
            .clone(),
    };
    let branches = connection
        .draft_worktree(source.clone())
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .expect("branch list");
    let trunk = branches
        .iter()
        .find(|branch| branch.name == "trunk")
        .unwrap();
    assert!(trunk.current);
    assert!(
        !client.exists(),
        "reading branches must not create client storage"
    );
    let registry = control.registry_snapshot().unwrap();
    assert_eq!(registry.workspaces.len(), 1);

    // Bypass draft admission: both Git checkout operations must be fenced by
    // the daemon, before allocating a managed directory or mutating Git.
    {
        use crate::{GitCancellation, RemoteGitOperation, RemoteGitResult};
        use octarium_api::git::{GitMutation, GitWorktreeCheckout};

        let lane = control.registry_client_at(&service).unwrap();
        lane.set_project_archived(&service, &source.project, registry.version.unwrap(), true)
            .unwrap();
        let workspace = control.open_workspace_key(key.clone()).unwrap();
        let explicit = directory.path().join("explicit-checkout");
        for action in [
            GitMutation::AddManagedWorktree {
                base: trunk.oid.clone(),
            },
            GitMutation::AddWorktree {
                path: explicit.clone(),
                checkout: GitWorktreeCheckout::Detached {
                    start_point: Some(trunk.oid.clone()),
                },
            },
        ] {
            let result = workspace
                .git()
                .execute(
                    RemoteGitOperation::Mutate(action),
                    &GitCancellation::default(),
                )
                .unwrap();
            let RemoteGitResult::Snapshot {
                mutation: Some(Err(error)),
                ..
            } = result
            else {
                panic!("archived project admitted Git checkout creation");
            };
            assert_eq!(error.code, octarium_api::ErrorCode::Rejected, "{error}");
        }
        assert!(!explicit.exists());
        assert!(!directory.path().join("data/worktrees").exists());
        let archived = control.registry_snapshot_at(&service).unwrap();
        assert!(archived.archived_projects.contains(&source.project));
        lane.set_project_archived(&service, &source.project, archived.version.unwrap(), false)
            .unwrap();
    }

    let result = connection
        .create_workspace(
            model.request,
            service,
            source.project,
            "Linked draft".into(),
            Some(trunk.oid.clone()),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    let (linked, project) = loop {
        if let Some(result) = result.lock().unwrap().take() {
            break result.expect("daemon creates and registers the worktree before returning");
        }
        assert!(
            Instant::now() < deadline,
            "linked workspace creation deadline"
        );
        thread::sleep(Duration::from_millis(10));
    };
    let snapshot = control.registry_snapshot().unwrap();
    assert_eq!(
        snapshot.projects.len(),
        1,
        "isolation must not register a project"
    );
    assert_eq!(snapshot.workspaces.len(), 2);
    assert_eq!(project.as_path(), root);
    let workspace = control.open_workspace_key(linked.clone()).unwrap();
    let path = workspace.workspace_root();
    assert_ne!(path, root);
    assert!(!path.starts_with(&client));
    assert_eq!(path.parent().unwrap().file_name().unwrap(), "worktrees");
    let name = path.file_name().unwrap().to_str().unwrap();
    assert_eq!(name.split('-').count(), 4);
    assert!(name.bytes().all(|b| b == b'-' || b.is_ascii_lowercase()));
    assert!(path.join(".git").is_file());
    assert_eq!(
        git(path, &["branch", "--show-current"]),
        format!("octarium/{name}")
    );
    assert_eq!(git(path, &["rev-parse", "HEAD"]), trunk.oid);
    assert!(!path.join("untouched.txt").exists());
    assert_eq!(git(&root, &["branch", "--show-current"]), "trunk");
    assert_eq!(
        std::fs::read(root.join("untouched.txt")).unwrap(),
        b"untracked source file"
    );
    let registry = wait_model(&connection, |m| {
        m.workspaces.iter().any(|row| row.key == linked)
    });
    assert!(
        registry
            .workspaces
            .iter()
            .any(|row| row.key == linked && row.project_id == project)
    );
    connection.stop();
}

#[test]
fn select_with_hints_loads_session_detail_without_waiting_for_reading_demand() {
    use octarium_api::commands::SessionOpenSource;

    let (connection, daemon, workspace, directory) = observed_workspace_fixture();
    wait_model(&connection, |model| model.service.is_some());
    let control = daemon.0.as_ref().unwrap().control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let session_key = SessionKey {
        workspace: workspace.clone(),
        session: octarium_domain::SessionId::new("hinted-session"),
    };
    let second = control
        .register_workspace(WireWorkspaceDefinition {
            id: "worker-other".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Other".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let saved = root.join("hinted.jsonl");
    let header =
        serde_json::json!({"type":"session","version":3,"id":session_key.session.0,"cwd":root});
    let message = serde_json::json!({"type":"message","id":"m1","parentId":null,"message":{"role":"user","content":"Hinted message arrives with workspace"}});
    std::fs::write(&saved, format!("{header}\n{message}\n")).unwrap();
    let remote = control.open_workspace_key(workspace.clone()).unwrap();
    let open = remote
        .backend()
        .command(Command::OpenSessionAt {
            session: session_key.clone(),
            source: SessionOpenSource::SavedFile(saved),
            workspace_root: root,
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match open.try_poll() {
            Ok(RequestPoll::Ready(result)) => {
                result.unwrap();
                break;
            }
            Err(error) if error.code != octarium_api::ErrorCode::Busy => panic!("poll: {error:?}"),
            _ => {
                assert!(Instant::now() < deadline, "open receipt");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    let other = connection.select(second).unwrap();
    wait_model(&connection, |model| {
        model.request == other && model.service.is_some()
    });

    // Switch back with session hints and WITHOUT sending set_reading_demand:
    // the worker pre-opens SessionDetail concurrently as part of workspace acquisition.
    let request = connection
        .select_with_hints(workspace, vec![session_key.clone()])
        .unwrap();
    let loaded = wait_model(&connection, |model| {
        model.request == request
            && model.history.contains_key(&session_key)
            && model
                .sessions
                .iter()
                .any(|row| row.key == session_key && !row.transcript.is_empty())
    });
    assert!(loaded.history.contains_key(&session_key));

    // Once real UI reading_demand arrives with an empty visible set, pending
    // hints are reconciled and the un-demanded reading is parked.
    connection.set_reading_demand(loaded.request, loaded.service.clone(), HashSet::new(), None);
    let reconciled = wait_model(&connection, |model| {
        model.request == request && !model.history.contains_key(&session_key)
    });
    assert!(!reconciled.history.contains_key(&session_key));
    connection.stop();
}

#[test]
fn warm_workspace_switch_restores_readings_after_observation() {
    use octarium_api::commands::SessionOpenSource;

    let (connection, daemon, workspace, directory) = observed_workspace_fixture();
    wait_model(&connection, |model| model.service.is_some());
    let control = daemon.0.as_ref().unwrap().control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let second = control
        .register_workspace(WireWorkspaceDefinition {
            id: "worker-warm-other".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Other".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();

    let remote = control.open_workspace_key(workspace.clone()).unwrap();
    let mut keys = Vec::new();
    for (id, text) in [
        ("pane-left", "Left split pane message"),
        ("pane-right", "Right split pane message"),
    ] {
        let session_key = SessionKey {
            workspace: workspace.clone(),
            session: octarium_domain::SessionId::new(id),
        };
        let saved = root.join(format!("{id}.jsonl"));
        let header = serde_json::json!({"type":"session","version":3,"id":id,"cwd":root});
        let message = serde_json::json!({"type":"message","id":"m1","parentId":null,"message":{"role":"user","content":text}});
        std::fs::write(&saved, format!("{header}\n{message}\n")).unwrap();
        let open = remote
            .backend()
            .command(Command::OpenSessionAt {
                session: session_key.clone(),
                source: SessionOpenSource::SavedFile(saved),
                workspace_root: root.clone(),
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match open.try_poll() {
                Ok(RequestPoll::Ready(result)) => {
                    result.unwrap();
                    break;
                }
                Err(error) if error.code != octarium_api::ErrorCode::Busy => {
                    panic!("poll: {error:?}")
                }
                _ => {
                    assert!(Instant::now() < deadline, "open receipt");
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
        keys.push(session_key);
    }

    // Visit Workspace B, then A with both panes to warm the in-memory reading cache.
    let to_b = connection.select(second.clone()).unwrap();
    wait_model(&connection, |model| {
        model.request == to_b && model.status == Status::Observing
    });
    let warm_a = connection
        .select_with_hints(workspace.clone(), keys.clone())
        .unwrap();
    wait_model(&connection, |model| {
        model.request == warm_a
            && model.status == Status::Observing
            && keys.iter().all(|key| model.history.contains_key(key))
    });

    // Switch away to Workspace B, then switch back to Workspace A.
    let away = connection.select(second).unwrap();
    wait_model(&connection, |model| {
        model.request == away && model.status == Status::Observing
    });
    let back = connection
        .select_with_hints(workspace, keys.clone())
        .unwrap();
    wait_model(&connection, |model| {
        model.request == back && model.status == Status::Observing
    });
    wait_model(&connection, |model| {
        model.request == back
            && keys.iter().all(|key| {
                model.history.contains_key(key)
                    && model
                        .sessions
                        .iter()
                        .any(|row| &row.key == key && !row.transcript.is_empty())
            })
    });
    connection.stop();
}

#[test]
fn attach_client_recovers_file_tree_after_daemon_starts_and_reconnects() {
    use octarium_ui_settings::preferences::{Preferences, Update};

    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("attach-tree-")
        .tempdir_in("/tmp")
        .unwrap();
    let root = directory.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = root.canonicalize().unwrap();
    std::fs::write(root.join("hello.txt"), "hello").unwrap();
    let socket = directory.path().join("d.sock");
    let client_dir = directory.path().join("client");
    std::fs::create_dir_all(&client_dir).unwrap();
    let profile = crate::management::LocalProfile::attach(&socket);
    let ready = Arc::new(AtomicBool::new(false));
    let connection =
        Connection::start_in(profile.clone(), client_dir.clone(), ready.clone()).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap();
    let pref_dir = client_dir.clone();
    let preferences = Preferences::start_with_local_retry_on(
        runtime.handle(),
        move || crate::preferences::load_local_preferences(&pref_dir),
        crate::preferences::open_profile_preferences(profile, client_dir),
    )
    .unwrap();
    connection.install_local_preferences(preferences.local_state());
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(Update::LocalLoaded(Ok(_))) = preferences.take() {
            break;
        }
        assert!(Instant::now() < deadline, "local preferences did not load");
        thread::sleep(Duration::from_millis(4));
    }
    preferences.activate();
    ready.store(true, Ordering::Release);

    // Wait for both worker and preferences to hit the unavailable external daemon.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut saw_worker_error = false;
    let mut saw_pref_error = false;
    while !(saw_worker_error && saw_pref_error) {
        if let Some(model) = connection.take()
            && model
                .error
                .as_deref()
                .is_some_and(|e| e.contains("no start authority"))
        {
            saw_worker_error = true;
        }
        if let Some(Update::Error(error)) = preferences.take() {
            assert!(error.contains("no start authority"), "{error}");
            saw_pref_error = true;
        }
        assert!(Instant::now() < deadline, "initial failure not observed");
        thread::sleep(Duration::from_millis(5));
    }

    // Start the external daemon after the initial failure, then reconnect.
    let daemon = DaemonGuard(Some(
        LocalDaemon::start(
            program,
            &socket,
            directory.path().join("data"),
            None,
            "attach-tree-test",
            "test",
        )
        .unwrap(),
    ));
    let control = daemon.0.as_ref().unwrap().control();
    control.register_project(&root, "AttachTree", None).unwrap();
    let key = control
        .register_workspace(WireWorkspaceDefinition {
            id: "attach-tree-ws".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "AttachTree".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();

    connection.reconnect().unwrap();
    wait_model(&connection, |model| {
        model.connected && model.workspaces.iter().any(|w| w.key == key)
    });
    connection.select(key).unwrap();
    let observing = wait_model(&connection, |model| {
        model.status == Status::Observing
            && model.files.preferences_error.is_none()
            && model
                .files
                .tree
                .as_ref()
                .is_some_and(|tree| tree.children.iter().any(|child| child.name == "hello.txt"))
    });
    assert!(observing.files.error.is_none());
    assert!(matches!(preferences.take(), Some(Update::Recovered(_))));
    connection.stop();
}

/// A project folder without `.git` is an ordinary state: the pane receives
/// absence instead of an error, and creation completes without reopening it.
#[test]
fn git_onboarding_creates_a_repository_from_absence_without_reopening() {
    use octarium_api::git::{GitInitRequest, GitMutation};
    use octarium_ui_git::reader::{GitAction, GitPresence};

    let (client, _daemon, _workspace, directory) = observed_workspace_fixture();
    // The fixture registers a plain project folder: no repository exists yet.
    let root = directory.path().join("project").canonicalize().unwrap();
    assert!(!root.join(".git").exists());

    let model = wait_model(&client, |m| m.git.scope.is_some());
    client.set_git_demand(model.request, model.service.clone());
    let absent = wait_model(&client, |m| matches!(m.git.presence, GitPresence::Absent));
    assert!(absent.git.error.is_none(), "{:?}", absent.git.error);
    assert!(absent.git.overview.is_none());
    assert!(absent.git.setup_step().is_some());

    let intent = |model: &crate::runtime::snapshot::Snapshot, action| GitIntent {
        scope: model.git.scope.clone().unwrap(),
        generation: model.git.generation,
        action,
    };
    client
        .git_intent(intent(&absent, GitAction::Probe))
        .expect("probe is admitted");
    let probed = wait_model(&client, |m| m.git.probe.is_some());
    assert_eq!(
        probed.git.setup.branch,
        probed.git.probe.as_deref().unwrap().default_branch
    );

    client
        .git_intent(intent(
            &probed,
            GitAction::Init(GitInitRequest {
                initial_branch: "trunk".into(),
                identity: Some(octarium_api::git::GitIdentity {
                    name: "Onboarding".into(),
                    email: "onboarding@example.invalid".into(),
                }),
            }),
        ))
        .expect("creation is admitted");
    let created = wait_model(&client, |m| {
        matches!(m.git.presence, GitPresence::Repository)
            && m.git
                .probe
                .as_deref()
                .is_some_and(|probe| probe.identity.is_some())
    });
    assert!(created.git.setup.initialized);
    assert!(root.join(".git").is_dir());
    let branch = std::process::Command::new("git")
        .current_dir(&root)
        .args(["symbolic-ref", "HEAD"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&branch.stdout).trim_end(),
        "refs/heads/trunk"
    );

    // The first commit is one intent: the reader stages then commits.
    std::fs::write(root.join("README.md"), "# Project\n").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let changed = loop {
        if let Some(model) = client.take()
            && model
                .git
                .overview
                .as_ref()
                .and_then(|overview| overview.status())
                .is_some_and(|status| !status.paths.is_empty())
        {
            break model;
        }
        if Instant::now() >= deadline {
            let model = client.take();
            panic!(
                "changes not observed: presence={:?} overview={} snapshot={} diag={:?}",
                model.as_ref().map(|m| m.git.presence.clone()),
                model.as_ref().is_some_and(|m| m.git.overview.is_some()),
                model.as_ref().is_some_and(|m| m.git.snapshot.is_some()),
                model.as_ref().and_then(|m| m.git.diagnostic.clone()),
            );
        }
        thread::sleep(Duration::from_millis(10));
    };
    let paths = changed
        .git
        .overview
        .as_ref()
        .and_then(|overview| overview.status())
        .map(octarium_ui_git::setup::commit_paths)
        .unwrap_or_default();
    assert!(!paths.is_empty());
    client
        .git_intent(intent(
            &changed,
            GitAction::FirstCommit {
                paths,
                message: "Initial commit".into(),
            },
        ))
        .expect("first commit is admitted");
    let committed = wait_model(&client, |m| {
        m.git
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.value.log.is_empty())
    });
    assert!(
        committed.git.setup.refusal.is_none(),
        "{:?}",
        committed.git.setup.refusal
    );
    assert_eq!(
        committed
            .git
            .snapshot
            .as_ref()
            .expect("committed snapshot")
            .value
            .log[0]
            .subject,
        "Initial commit"
    );

    // A mutation that would overwrite the repository identity is refused in
    // the pane and leaves the configured author untouched.
    client
        .git_intent(intent(
            &committed,
            GitAction::Mutate(GitMutation::SetIdentity {
                identity: octarium_api::git::GitIdentity {
                    name: "Renamed".into(),
                    email: "renamed@example.invalid".into(),
                },
            }),
        ))
        .expect("identity mutation is admitted");
    let refused = wait_model(&client, |m| {
        m.git
            .setup
            .refusal
            .as_deref()
            .is_some_and(|r| r.contains("already configured"))
    });
    assert!(refused.git.presence == GitPresence::Repository);
    let name = std::process::Command::new("git")
        .current_dir(&root)
        .args(["config", "--local", "--get", "user.name"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&name.stdout).trim_end(),
        "Onboarding"
    );
}
