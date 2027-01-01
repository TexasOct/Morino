//! Real worker/Unix/daemon failure seam, without mounting a native window.
use std::{
    collections::HashSet,
    fs::OpenOptions,
    os::unix::net::UnixListener,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::Waker,
    thread,
    time::{Duration, Instant},
};

use morino_api::{
    Command, CommandResult, DraftScope, ErrorCode, MessageKey, Query, QueryResult, RequestPoll,
    ServiceId, SessionKey, WorkspaceKey,
    commands::SessionOpenSource,
    files::FilesClientPersistence,
    git::{
        GitIdentity, GitInitRequest, GitMutation, GitOperation, GitOperationResult,
        GitWorktreeCheckout,
    },
    identity::FileKey,
    snapshots::ViewportSource,
};
use morino_client::{
    ClientControl, LocalDaemon, RegistryCommandObservation, RemoteError, RemoteWorkspace,
    service_tests::{
        ClientDraftPersistenceHost, ClientInstaller, Connection, LocalFileTreePreferences,
        LocalProfile, load_local_preferences, open_profile_preferences, open_remote_preferences,
    },
};
use morino_domain::{
    SessionId,
    files::{DraftSourceState, FileDraft, LineEnding},
    workspace::WorkspaceFileId,
};
use morino_ui_core::{
    ipc::{async_runtime, request::RequestError},
    runtime::scope::Scoped,
};
use morino_ui_files::{browser::FilesView, runtime::FilesHandle};
use morino_ui_git::{
    plugin::GitHandle,
    reader::{GitAction, GitIntent, GitLogPage, GitPresence, GitView},
};
use morino_ui_sessions::{
    controller::{
        SessionController,
        sync::details::{Details, WarmReadings},
    },
    plugin::{SessionsHandle, SessionsPublication, SessionsWorkspaceOwner as _},
    reading::viewport_cache::Cache,
};
use morino_ui_workspace::snapshot::{RemoveProject, Snapshot, Status};

type WorkspaceHandle = morino_ui_workspace::runtime::WorkspaceHandle<RegistryCommandObservation>;
use morino_service_tests::process::SpawnedDaemon;
use morino_wire::{catalog::WireWorkspaceDefinition, ids::WirePath};

#[path = "runtime/native_history_pages.rs"]
mod native_history_pages;

fn install_features() -> ClientInstaller {
    Box::new(|env, owner, workers| {
        let (handle, feature) = morino_ui_git::plugin::install(env)?;
        owner.git = Some(handle);
        workers.register(feature);
        let (term_handle, term_feature) =
            morino_ui_terminal::binding::build::<RemoteWorkspace>(env);
        owner.terminal = Some(term_handle);
        workers.register(Box::new(term_feature));
        let (files, files_feature) =
            morino_ui_files::plugin::build::<RemoteWorkspace, _>(env, ClientDraftPersistenceHost);
        owner.files = Some(files);
        workers.register(Box::new(files_feature));
        let (sessions, sessions_feature) = morino_ui_sessions::plugin::build::<RemoteWorkspace>(
            env,
            async_runtime::runtime().clone(),
            None,
        );
        owner.sessions = Some(sessions);
        workers.register(Box::new(sessions_feature));
        Ok(())
    })
}

fn sessions_handle(connection: &Connection) -> &SessionsHandle {
    connection
        .feature::<SessionsHandle>()
        .expect("sessions feature installed")
}

fn wait_sessions_scoped(
    connection: &Connection,
    predicate: impl Fn(&Scoped<SessionsPublication>) -> bool,
) -> Scoped<SessionsPublication> {
    let sessions = sessions_handle(connection);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let scoped = sessions.take_for_snapshot();
        if predicate(&scoped) {
            return scoped;
        }
        assert!(Instant::now() < deadline, "sessions projection deadline");
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_sessions(
    connection: &Connection,
    predicate: impl Fn(&SessionsPublication) -> bool,
) -> SessionsPublication {
    wait_sessions_scoped(connection, |scoped| predicate(&scoped.value)).value
}

fn files_handle(connection: &Connection) -> &FilesHandle<RemoteWorkspace> {
    connection
        .feature::<FilesHandle<RemoteWorkspace>>()
        .expect("files feature installed")
}

fn wait_files(connection: &Connection, predicate: impl Fn(&FilesView) -> bool) -> FilesView {
    let files = files_handle(connection);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let _ = files.try_take();
        let view = files.snapshot().value.view;
        if predicate(&view) {
            return view;
        }
        assert!(Instant::now() < deadline, "files projection deadline");
        thread::sleep(Duration::from_millis(10));
    }
}

fn git_handle(connection: &Connection) -> &GitHandle {
    connection
        .feature::<GitHandle>()
        .expect("git feature installed")
}

fn wait_git(connection: &Connection, predicate: impl Fn(&GitView) -> bool) -> GitView {
    let git = git_handle(connection);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let _ = git.try_take();
        let view = git.snapshot().view;
        if predicate(&view) {
            return view;
        }
        assert!(Instant::now() < deadline, "git projection deadline");
        thread::sleep(Duration::from_millis(10));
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
    let listener = UnixListener::bind(&socket).unwrap();
    listener.set_nonblocking(true).unwrap();
    let ready = Arc::new(AtomicBool::new(false));
    let connection = Connection::start_in(
        LocalProfile::attach(socket),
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
    use morino_store::persistence::{
        ClientNavigation, ClientPreferenceCoordinator, dock::WorkspaceSnapshot,
    };

    let (connection, daemon, key, directory) = observed_workspace_fixture();
    let files_view = wait_files(&connection, |view| view.scope.is_some());
    let current = wait_model(&connection, |model| model.service.is_some());
    let editor = files_handle(&connection)
        .editor(&key)
        .expect("the real editor has attached");
    let control = daemon.control();
    let client = directory.path().join("preferences");
    std::fs::create_dir(&client).unwrap();
    let open = || open_remote_preferences(control, &client, key.backend.clone());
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
    let original_scope = files_view.scope.clone().unwrap();
    let first_service = current.service.clone();
    let service = current.registry_service.unwrap();
    connection
        .feature::<WorkspaceHandle>()
        .unwrap()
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
            .open(original_scope, WorkspaceFileId::new("file.txt").unwrap())
            .is_err(),
        "old editor admission stays fenced"
    );

    connection
        .feature::<WorkspaceHandle>()
        .unwrap()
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
    let first_files = wait_files(&connection, |view| view.scope.is_some());
    let first = wait_model(&connection, |model| model.service.is_some());
    let other = daemon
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
        .feature::<WorkspaceHandle>()
        .unwrap()
        .workspace_archive(first.request, first.registry_service.clone().unwrap(), None)
        .unwrap();
    wait_model(&connection, |model| {
        model.workspaces.iter().any(|row| row.key == other)
    });
    let request = connection.select(other.clone()).unwrap();
    let neighbor = wait_model(&connection, |model| {
        model.request == request && model.service.is_some()
    });
    let neighbor_files = wait_files(&connection, |view| {
        view.scope
            .as_ref()
            .is_some_and(|scope| scope.request == request)
    });
    assert_eq!(neighbor.selected.as_ref(), Some(&other));
    assert_eq!(neighbor_files.scope.as_ref().unwrap().workspace, other);

    let request = connection.select(key.clone()).unwrap();
    let revisited = wait_model(&connection, |model| {
        model.request == request
            && model.service.is_some()
            && model.workspaces.iter().any(|row| row.key == other)
    });
    let revisited_files = wait_files(&connection, |view| {
        view.scope
            .as_ref()
            .is_some_and(|scope| scope.request == request)
    });
    connection
        .feature::<WorkspaceHandle>()
        .unwrap()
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
    assert_ne!(revisited_files.scope, first_files.scope);

    let request = connection.select(other.clone()).unwrap();
    let reopened = wait_model(&connection, |model| {
        model.request == request && model.service.is_some()
    });
    assert_eq!(reopened.selected, Some(other));
    assert_eq!(reopened.service, neighbor.service);
    connection.stop();
}

#[test]
fn archiving_a_prewarmed_non_selected_workspace_evicts_prewarm_and_succeeds() {
    use morino_ui_core::runtime::worker::{WorkerEvent, WorkerHost, WorkerPlugin};

    struct PrewarmProbe {
        target: WorkspaceKey,
        started: Arc<AtomicBool>,
        cancelled: Arc<AtomicBool>,
    }

    impl WorkerPlugin for PrewarmProbe {
        fn id(&self) -> &'static str {
            "prewarm-probe"
        }

        fn event(&mut self, event: WorkerEvent<'_>, _host: &mut dyn WorkerHost) {
            match event {
                WorkerEvent::PrewarmStart { target } if target.workspace == &self.target => {
                    self.started.store(true, Ordering::Release);
                }
                WorkerEvent::PrewarmCancel { workspace, .. } if workspace == &self.target => {
                    self.cancelled.store(true, Ordering::Release);
                }
                _ => {}
            }
        }
    }

    let (connection, daemon, ws_a, directory) = registered_workspace_fixture(|_| {});
    let root = directory.path().join("project").canonicalize().unwrap();
    let ws_b = daemon
        .control()
        .register_workspace(WireWorkspaceDefinition {
            id: "prewarm-target".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Prewarm target".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    connection.stop();

    let prewarm_started = Arc::new(AtomicBool::new(false));
    let prewarm_cancelled = Arc::new(AtomicBool::new(false));
    let started_flag = prewarm_started.clone();
    let cancelled_flag = prewarm_cancelled.clone();
    let target_key = ws_b.clone();
    let installer: ClientInstaller = Box::new(move |env, owner, workers| {
        let (handle, feature) = morino_ui_git::plugin::install(env)?;
        owner.git = Some(handle);
        workers.register(feature);
        let (term_handle, term_feature) =
            morino_ui_terminal::binding::build::<RemoteWorkspace>(env);
        owner.terminal = Some(term_handle);
        workers.register(Box::new(term_feature));
        let (files, files_feature) =
            morino_ui_files::plugin::build::<RemoteWorkspace, _>(env, ClientDraftPersistenceHost);
        owner.files = Some(files);
        workers.register(Box::new(files_feature));
        let (sessions, sessions_feature) = morino_ui_sessions::plugin::build::<RemoteWorkspace>(
            env,
            async_runtime::runtime().clone(),
            None,
        );
        owner.sessions = Some(sessions);
        workers.register(Box::new(sessions_feature));
        workers.register(Box::new(PrewarmProbe {
            target: target_key,
            started: started_flag,
            cancelled: cancelled_flag,
        }));
        Ok(())
    });

    let store_dir = directory.path().join("client-store");
    std::fs::create_dir(&store_dir).unwrap();
    let store =
        morino_ui_core::store::ClientStore::open_on(&store_dir, async_runtime::runtime()).unwrap();
    let connection = Connection::start_isolated_with(
        directory.path().join("d.sock"),
        directory.path().join("client-2"),
        installer,
    )
    .unwrap();
    connection.install_presentation_store(store);
    wait_model(&connection, |model| {
        model.connected && model.workspaces.iter().any(|row| row.key == ws_b)
    });
    connection.select(ws_a.clone()).unwrap();
    let observed = wait_model(&connection, |model| {
        model.selected.as_ref() == Some(&ws_a) && model.service.is_some()
    });
    connection.prewarm_after_window_layout();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !prewarm_started.load(Ordering::Acquire) {
        assert!(
            Instant::now() < deadline,
            "background prewarm did not acquire non-selected workspace"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let reply = connection
        .feature::<WorkspaceHandle>()
        .unwrap()
        .workspace_archive_with_reply(
            observed.request,
            observed.registry_service.unwrap(),
            ws_b.clone(),
            observed.registry_version.unwrap(),
            true,
        )
        .unwrap();
    connection.wake_worker();
    let outcome = reply
        .recv_timeout(Duration::from_secs(10))
        .expect("archive reply timed out");
    assert_eq!(outcome, Ok(()));
    assert!(
        prewarm_cancelled.load(Ordering::Acquire),
        "prewarm probe should be cancelled when archiving prewarmed workspace"
    );
    let archives = daemon.control().registry_snapshot().unwrap();
    assert!(
        !archives
            .workspaces
            .iter()
            .any(|row| row.id == ws_b.workspace)
    );
    connection.stop();
}

#[test]
fn interactive_workspace_archive_refreshes_stale_revision_and_survives_request_advance() {
    let (connection, daemon, ws_a, directory) = observed_workspace_fixture();
    let first = wait_model(&connection, |model| {
        model.selected.as_ref() == Some(&ws_a) && model.service.is_some()
    });
    let stale_request = first.request;
    let stale_version = first.registry_version.clone().unwrap();
    let service = first.registry_service.clone().unwrap();
    let root = directory.path().join("project").canonicalize().unwrap();

    // Register a second workspace to bump BackendState.revision, then advance
    // `connection.request` by selecting it.
    let ws_b = daemon
        .control()
        .register_workspace(WireWorkspaceDefinition {
            id: "neighbor-ws".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Neighbor".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let next_request = connection.select(ws_b.clone()).unwrap();
    assert_ne!(next_request, stale_request);
    wait_model(&connection, |model| {
        model.request == next_request && model.service.is_some()
    });

    // Archive ws_a using the stale request counter and stale RegistryVersion.
    let reply = connection
        .feature::<WorkspaceHandle>()
        .unwrap()
        .workspace_archive_with_reply(
            stale_request,
            service.clone(),
            ws_a.clone(),
            stale_version,
            true,
        )
        .unwrap();
    connection.wake_worker();
    let outcome = reply
        .recv_timeout(Duration::from_secs(10))
        .expect("archive reply timed out");
    assert_eq!(outcome, Ok(()));
    assert!(
        !daemon
            .control()
            .registry_snapshot()
            .unwrap()
            .workspaces
            .iter()
            .any(|row| row.id == ws_a.workspace)
    );

    // When another independent daemon client holds ws_b, interactive archive
    // must report the real Busy error instead of succeeding silently.
    let _external_holder = daemon
        .control()
        .open_workspace_key(ws_b.clone())
        .expect("external observer opens ws_b");
    let current_version = daemon
        .control()
        .registry_snapshot()
        .unwrap()
        .version
        .unwrap();
    let current_version = morino_api::snapshots::RegistryVersion {
        generation: current_version.generation,
        revision: current_version.revision,
    };
    let busy_reply = connection
        .feature::<WorkspaceHandle>()
        .unwrap()
        .workspace_archive_with_reply(next_request, service, ws_b, current_version, true)
        .unwrap();
    connection.wake_worker();
    let busy_outcome = busy_reply
        .recv_timeout(Duration::from_secs(10))
        .expect("busy archive reply timed out");
    let err = busy_outcome.expect_err("external observer must block archive");
    assert!(
        err.to_lowercase().contains("observer") || err.to_lowercase().contains("busy"),
        "expected observer/busy detail, got: {err}"
    );
    connection.stop();
}

#[test]
fn link_loss_retains_model_and_selection_for_link_recovery() {
    let (connection, daemon, key, _directory) = observed_workspace_fixture();
    let observed = wait_model(&connection, |model| model.service.is_some());
    let request = observed.request;
    assert_eq!(observed.selected.as_ref(), Some(&key));
    assert!(observed.registry_service.is_some());
    let observed_sessions = wait_sessions_scoped(&connection, |scoped| {
        scoped.scope.request == request && scoped.scope.service.is_some()
    });
    assert!(observed_sessions.value.sessions.is_empty());

    // Stop only this fixture, never the user's daemon or a discovered process.
    daemon.shutdown();
    let failed = wait_model(&connection, |model| {
        model.status == Status::ObservationUnavailable
    });
    let failed_sessions = sessions_handle(&connection).snapshot().value;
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
    // A failure publishes the replaced row set itself; the window derives the
    // replay per key, so no separate reset flag travels with it.
    assert!(failed_sessions.sessions.is_empty());
    assert!(failed_sessions.history.is_empty());
    assert!(
        !connection
            .feature::<morino_ui_terminal::binding::TerminalHandle<RemoteWorkspace>>()
            .unwrap()
            .has_current_authority_for_test(&key)
    );
    connection.stop();
}

#[test]
fn link_loss_reconnects_and_reacquires_the_same_workspace() {
    let (connection, daemon, key, directory) = observed_workspace_fixture();
    let observed = wait_model(&connection, |model| model.service.is_some());
    let request = observed.request;
    assert_eq!(observed.selected.as_ref(), Some(&key));
    let program = std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let socket = directory.path().join("d.sock");
    let data = directory.path().join("data");
    daemon.shutdown();
    let failed = wait_model(&connection, |model| {
        model.status == Status::ObservationUnavailable
    });
    assert!(failed.error.is_some());
    assert_eq!(failed.selected.as_ref(), Some(&key));
    // The same endpoint and data root restore the same service generation.
    let _restarted =
        SpawnedDaemon::start(program, &socket, &data, None, "worker-test", "test").unwrap();
    let recovered = wait_model(&connection, |model| {
        model.connected && model.service.is_some() && model.selected.as_ref() == Some(&key)
    });
    assert_eq!(recovered.request, request);
    assert!(recovered.error.is_none());
    connection.stop();
}

#[test]
fn switching_workspace_during_link_recovery_acquires_latest_selection() {
    let (connection, daemon, key_a, directory) = observed_workspace_fixture();
    let root = directory.path().join("project").canonicalize().unwrap();
    let key_b = daemon
        .control()
        .register_workspace(WireWorkspaceDefinition {
            id: "worker-switch-target".into(),
            project: WirePath::from_path(&root).unwrap(),
            checkout: None,
            name: "Switch Target".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    wait_model(&connection, |model| {
        model.service.is_some() && model.selected.as_ref() == Some(&key_a)
    });
    let program = std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let socket = directory.path().join("d.sock");
    let data = directory.path().join("data");
    daemon.shutdown();
    let failed = wait_model(&connection, |model| {
        model.status == Status::ObservationUnavailable && model.reconnect.active
    });
    assert_eq!(failed.selected.as_ref(), Some(&key_a));

    // Switch target while recovery is active and the link is still down.
    let switched_request = connection.select(key_b.clone()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let switched_pending = loop {
        if let Some(model) = connection.take()
            && model.request == switched_request
            && model.selected.as_ref() == Some(&key_b)
            && model.status == Status::ObservationUnavailable
        {
            break model;
        }
        assert!(Instant::now() < deadline, "switched pending deadline");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(switched_pending.selected.as_ref(), Some(&key_b));
    assert!(switched_pending.reconnect.active);

    let _restarted =
        SpawnedDaemon::start(program, &socket, &data, None, "worker-test", "test").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    let recovered = loop {
        if let Some(model) = connection.take()
            && model.connected
            && model.service.is_some()
            && model.status == Status::Observing
        {
            break model;
        }
        assert!(Instant::now() < deadline, "recovery deadline");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(recovered.request, switched_request);
    assert_eq!(recovered.selected.as_ref(), Some(&key_b));
    assert!(recovered.error.is_none());
    assert!(!recovered.reconnect.active);
    connection.stop();
}

#[test]
fn link_loss_keeps_open_session_messages_until_recovery_begins() {
    let (connection, daemon, workspace, directory) = observed_workspace_fixture();
    wait_model(&connection, |model| model.service.is_some());
    let control = daemon.control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let session_key = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("retained-session"),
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
            Err(error) if error.code != ErrorCode::Busy => panic!("poll: {error:?}"),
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
    wait_model(&connection, |model| {
        model.request == request && model.service.is_some()
    });
    let loaded = wait_sessions_scoped(&connection, |scoped| {
        scoped.scope.request == request
            && scoped.scope.service.is_some()
            && scoped
                .value
                .sessions
                .iter()
                .any(|row| row.key == session_key && !row.transcript.is_empty())
    });
    assert!(loaded.value.history.contains_key(&session_key));
    let _directory = directory;
    daemon.shutdown();
    let failed = wait_model(&connection, |model| {
        model.status == Status::ObservationUnavailable
    });
    let failed_sessions = sessions_handle(&connection).snapshot().value;
    let retained = failed_sessions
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
    use morino_ui_sessions::message::navigation::{
        Navigation, NavigationIntent, PublishedProjection, ViewportAnchor, ViewportSample,
    };

    let (connection, daemon, workspace, directory) = observed_workspace_fixture();
    wait_model(&connection, |model| model.service.is_some());
    let control = daemon.control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let key = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("cached-reading"),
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
    let verify = |source: &ViewportSource| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match remote.verify_viewport_source(&key, source) {
                Ok(current) => break current,
                Err(RemoteError::Operation(error))
                    if error.code == ErrorCode::Busy && Instant::now() < deadline =>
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
            Err(error) if error.code != ErrorCode::Busy => panic!("poll: {error:?}"),
            // Brief contention while polling the same receipt is not a new Open.
            _ => {
                assert!(Instant::now() < deadline, "open receipt");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    wait_sessions(&connection, |model| {
        model.sessions.iter().any(|row| row.key == key)
    });
    let visible = |connection: &Connection, request: u64, service: Option<ServiceId>| {
        sessions_handle(connection).set_reading_demand(
            request,
            service,
            HashSet::from([key.clone()]),
            None,
        );
    };
    let control_model = wait_model(&connection, |model| model.service.is_some());
    visible(
        &connection,
        control_model.request,
        control_model.service.clone(),
    );
    let mut live_scoped = wait_sessions_scoped(&connection, |scoped| {
        scoped
            .value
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
            if let Some(next) = sessions_handle(&connection).try_take() {
                live_scoped = next;
            }
            let live = &live_scoped.value;
            let row = live.sessions.iter().find(|row| row.key == key).unwrap();
            if !following && live.history[&key].navigation.following {
                sessions_handle(&connection)
                    .mailbox()
                    .navigate_messages(
                        live_scoped.scope.request,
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
            sessions_handle(&connection)
                .mailbox()
                .navigate_messages(
                    live_scoped.scope.request,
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
            if let Some(entry) = Cache::open_bookmarks(client_dir.join("sessions")).get(&key)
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
        use morino_api::commands::CommandResult;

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
                Err(error) if error.code != ErrorCode::Busy => panic!("{error:?}"),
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
        let mut file = OpenOptions::new().append(true).open(&saved).unwrap();
        let mut parent = "origin".to_owned();
        for i in 1..=360 {
            let id = format!("msg-{i}");
            writeln!(file, "{}", serde_json::json!({"type":"message","id":id,"parentId":parent,"message":{"role":"user","content":format!("Later message {i}")}})).unwrap();
            parent = id;
        }
        drop(file);
        let socket = directory.path().join("d.sock");
        let new_daemon = SpawnedDaemon::from_local(
            LocalDaemon::start(
                std::env::var_os("MORINO_TEST_DAEMON").unwrap(),
                &socket,
                directory.path().join("data"),
                None,
                "worker-test",
                "test",
            )
            .unwrap(),
        );
        let new_remote = new_daemon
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
                Err(error) if error.code != ErrorCode::Busy => panic!("{error:?}"),
                _ => {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(5));
                }
            }
        }
        let restarted =
            Connection::start_isolated_with(socket, client_dir, install_features()).unwrap();
        wait_model(&restarted, |m| m.connected);
        let request = restarted.select(workspace.clone()).unwrap();
        let ready = wait_model(&restarted, |m| m.request == request && m.service.is_some());
        wait_sessions_scoped(&restarted, |scoped| {
            scoped.scope.request == request
                && scoped.value.sessions.iter().any(|row| row.key == key)
        });
        visible(&restarted, ready.request, ready.service.clone());
        let first = wait_sessions(&restarted, |m| {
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
        let target = Cache::open_bookmarks(client_dir.join("sessions"))
            .get(&key)
            .unwrap()
            .capture
            .bookmark
            .clone()
            .expect("durable capture");
        // This probe bypasses the production pager to check strict hit/miss
        // semantics. Transient registry contention is neither a hit nor a miss.
        let lookup = |target: MessageKey| {
            let deadline = Instant::now() + Duration::from_secs(2);
            let mut pending = None;
            loop {
                assert!(Instant::now() < deadline, "strict lookup deadline");
                if pending.is_none() {
                    match remote.backend().query(Query::SessionHistoryAround {
                        target: target.clone(),
                    }) {
                        Ok(request) => pending = Some(request),
                        Err(e) if e.code == ErrorCode::Busy => (),
                        Err(e) => break Err(e),
                    }
                }
                if let Some(request) = &pending {
                    match request.try_poll() {
                        Ok(RequestPoll::Ready(Err(e))) if e.code == ErrorCode::Busy => {
                            pending = None
                        }
                        Ok(RequestPoll::Ready(result)) => break result,
                        Err(e) if e.code != ErrorCode::Busy => panic!("{e:?}"),
                        _ => (), // Retain the original pending/contended receipt.
                    }
                }
                thread::sleep(Duration::from_millis(25));
            }
        };
        let QueryResult::SessionHistoryPage(page) = lookup(target.clone()).unwrap() else {
            panic!("expected page")
        };
        assert!(
            page.entries
                .iter()
                .any(|e| e.meta.id.as_ref() == Some(&target.entry_id))
        );
        let mut missing = target.clone();
        missing.entry_id = "nonexistent".into();
        assert_eq!(lookup(missing).unwrap_err().code, ErrorCode::NotFound);
        let mut stale = target;
        stale.source_epoch += 1;
        assert_eq!(
            lookup(stale).unwrap_err().code,
            ErrorCode::HistoryResetRequired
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
        let accepted_sessions = wait_sessions_scoped(connection, |scoped| {
            scoped.scope.request == request && scoped.scope.service.is_some()
        });
        assert!(accepted_sessions.value.viewport_previews.is_empty());
        assert_eq!(accepted.service.as_ref(), Some(&proof.service));
        assert!(verify(&proof), "publication changed across selection");
        visible(connection, accepted.request, accepted.service.clone());
        let first_scoped = wait_sessions_scoped(connection, |scoped| {
            scoped.scope.request == request
                && (scoped.value.history.contains_key(&key)
                    || scoped.value.viewport_previews.contains_key(&key))
        });
        let first = &first_scoped.value;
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
            assert!(sessions_handle(connection).preview_is_current(
                first_scoped.scope.request,
                &key,
                preview,
            ));
            preview.mounted.store(true, Ordering::Release);
            let live = wait_sessions(connection, |model| model.history.contains_key(&key));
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
    let restarted = Connection::start_isolated_with(
        directory.path().join("d.sock"),
        client_dir,
        install_features(),
    )
    .unwrap();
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
            Err(error) if error.code != ErrorCode::Busy => panic!("poll: {error:?}"),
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
    visible(&restarted, accepted.request, accepted.service.clone());
    let first = wait_sessions_scoped(&restarted, |scoped| {
        scoped.scope.request == request
            && (scoped.value.viewport_previews.contains_key(&key)
                || scoped.value.history.contains_key(&key))
    })
    .value;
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
    let client_git = git_handle(&client);
    client_git.set_demand(first.request, first.service);
    let live = wait_git(&client, |view| view.status().is_some());
    assert_eq!(live.status().unwrap().paths.len(), 1);
    let _ = select(neighbor);
    assert!(client_git.snapshot().view.displayed_status().is_none());

    // No demand has been issued for the returning request, so a live Git
    // baseline cannot account for the status on its first observed frame.
    let returned = select(key);
    let returned_view = client_git.snapshot().view;
    assert!(returned_view.status().is_none());
    assert_eq!(returned_view.displayed_status(), live.status());
    client_git.set_demand(returned.request, returned.service);
    let fresh = wait_git(&client, |view| view.status().is_some());
    assert!(fresh.cached_overview.is_none());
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
    let ready_snapshot = |conn: &Connection| {
        let model = wait_model(conn, |m| {
            m.status == Status::Observing && m.service.is_some()
        });
        let view = wait_git(conn, |v| v.scope.is_some());
        (model, view)
    };
    let (a, a_view) = ready_snapshot(&client);
    let other = Connection::start_isolated_with(
        directory.path().join("d.sock"),
        directory.path().join("other"),
        install_features(),
    )
    .unwrap();
    wait_model(&other, |m| m.status == Status::SelectWorkspace);
    other.select(key.clone()).unwrap();
    let (b, b_view) = ready_snapshot(&other);
    for view in [&a_view, &b_view] {
        assert!(view.overview.is_none() && !view.overview_pending);
        assert!(view.snapshot.is_none() && !view.loading);
    }
    let client_git = git_handle(&client);
    let other_git = git_handle(&other);
    client_git.set_demand(a.request, a.service.clone());
    other_git.set_demand(b.request, b.service.clone());
    let expect_branch = |conn: &Connection, branch: &str| {
        let view = wait_git(conn, |view| {
            !matches!(view.presence, GitPresence::Unknown)
                && view
                    .overview
                    .as_ref()
                    .and_then(|o| o.status())
                    .is_some_and(|s| s.head.branch.as_deref() == Some(branch))
        });
        assert!(
            matches!(view.presence, GitPresence::Repository),
            "{:?}",
            view.diagnostic
        );
        assert!(view.snapshot.is_none() && !view.loading);
    };
    expect_branch(&client, "main");
    expect_branch(&other, "main");
    git(&["switch", "-c", "next"]);
    expect_branch(&client, "next");
    expect_branch(&other, "next");
    client_git.set_demand(a.request, None);
    wait_git(&client, |view| {
        view.overview.is_none() && !view.overview_pending
    });
    std::fs::write(root.join("unpushed.txt"), "worktree only").unwrap();
    let view = wait_git(&other, |view| {
        view.overview
            .as_ref()
            .and_then(|o| o.status())
            .is_some_and(|s| !s.paths.is_empty())
    });
    assert!(
        matches!(view.presence, GitPresence::Repository),
        "{:?}",
        view.diagnostic
    );
    assert!(view.snapshot.is_none());
    client_git.set_demand(a.request, a.service);
    expect_branch(&client, "next");

    // The overview did not load any commits; the explicit history action can
    // still fetch them from the already acquired workspace.
    other_git
        .submit(GitIntent {
            scope: view.scope.unwrap(),
            generation: view.generation,
            action: GitAction::Observe,
        })
        .unwrap();
    let history = wait_git(&other, |view| {
        view.error.is_some() || view.snapshot.is_some()
    });
    assert!(history.error.is_none(), "{:?}", history.error);
    let snapshot = history.snapshot.unwrap();
    assert_eq!(snapshot.value.log.len(), 1);
    assert_eq!(snapshot.value.log[0].subject, "initial");

    // Graph history is a negotiated operation on the same leased daemon lane,
    // but must never populate or replace the right drawer's HEAD history.
    use morino_api::git::{GitCommitTarget, GitDiffContent, GitGraphFilter, GitGraphQuery};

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
        other_git
            .submit(GitIntent {
                scope: history.scope.clone().unwrap(),
                generation,
                action: GitAction::Graph(GitGraphQuery {
                    limit: 1,
                    filter: filter.clone(),
                    cursor,
                    topology: false,
                }),
            })
            .unwrap();
        let view = wait_git(&other, |v| v.generation > generation && !v.loading);
        assert!(view.graph_error.is_none(), "{:?}", view.graph_error);
        view
    };
    let first = graph_page(history.generation, None);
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
    other_git
        .submit(GitIntent {
            scope: second.scope.unwrap(),
            generation: second.generation,
            action: GitAction::Changes(target.clone()),
        })
        .unwrap();
    let detail = wait_git(&other, |v| v.generation > second.generation && !v.loading);
    assert!(detail.error.is_none(), "{:?}", detail.error);
    let changes = detail.changes.as_ref().unwrap();
    assert_eq!(changes.commit, target.commit);
    assert_eq!(changes.body, "Graph body");
    assert_eq!(changes.author_email, "fixture@example.test");
    assert_eq!(changes.lines[0].unwrap().added, 1);
    let submit = |view: &GitView, action| {
        other_git
            .submit(GitIntent {
                scope: view.scope.clone().unwrap(),
                generation: view.generation,
                action,
            })
            .unwrap();
        let next = wait_git(&other, |v| v.generation > view.generation && !v.loading);
        assert!(next.error.is_none(), "{:?}", next.error);
        next
    };
    let topology = submit(
        &detail,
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
    wait_git(&other, |v| {
        v.status().and_then(|s| s.head.branch.as_deref()) == Some("main")
    });
    for action in [GitAction::Log(GitLogPage::Latest(1)), GitAction::Observe] {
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
    let rejected = other_git.submit(GitIntent {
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
    let failed = wait_git(&other, |v| v.graph_error.is_some());
    assert_eq!(failed.graph.as_ref(), Some(accepted));
    assert_eq!(failed.graph_filter.as_ref(), Some(&filter));
    other_git.set_demand(b.request, None);
    let hidden = wait_git(&other, |v| v.overview.is_none() && !v.overview_pending);
    assert_eq!(hidden.graph.as_ref(), Some(accepted));
    assert_eq!(hidden.topology, view.topology);
    other_git.set_demand(b.request, b.service.clone());
    let shown = wait_git(&other, |v| v.overview.is_some());
    assert_eq!(shown.graph.as_ref(), Some(accepted));
    assert_eq!(shown.topology, view.topology);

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
            Err(RequestError::Operation(error)) if error.code == ErrorCode::Denied => {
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
            Err(RequestError::Closed(reason)) if reason.contains("lease ended") => {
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
    let lost = wait_git(&other, |v| {
        matches!(v.presence, GitPresence::Failed | GitPresence::Absent)
    });
    assert!(lost.generation > shown.generation);
    assert!(lost.graph.is_none());
    assert!(lost.topology.is_none());
    assert!(lost.changes.is_none());
    assert!(lost.diff.is_none());
    assert!(!lost.knows_commit(&range));
}

fn observed_workspace_fixture() -> (Connection, SpawnedDaemon, WorkspaceKey, tempfile::TempDir) {
    let fixture = registered_workspace_fixture(|_| {});
    fixture.0.select(fixture.2.clone()).unwrap();
    fixture
}

fn registered_workspace_fixture(
    prepare: impl FnOnce(&Path),
) -> (Connection, SpawnedDaemon, WorkspaceKey, tempfile::TempDir) {
    let program = std::env::var_os("MORINO_TEST_DAEMON")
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
    let daemon = SpawnedDaemon::start(
        program,
        &socket,
        directory.path().join("data"),
        None,
        "worker-test",
        "test",
    )
    .unwrap();
    let control = daemon.control();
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
    let connection = Connection::start_isolated_with(
        socket,
        directory.path().join("client"),
        install_features(),
    )
    .unwrap();
    wait_model(&connection, |model| {
        model.connected && model.status == Status::SelectWorkspace
    });
    (connection, daemon, key, directory)
}

#[test]
fn prewarmed_detail_can_seed_reading_before_window_demand() {
    let (_connection, daemon, workspace, directory) = registered_workspace_fixture(|_| {});
    let control = daemon.control();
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

    let reader = control.open_workspace_key(workspace.clone()).unwrap();
    let service = reader.backend().identity();
    let mut controller =
        SessionController::observe_workspace(reader.backend(), workspace, None).unwrap();
    let mut details = Details::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    let (_, mut inbox) = morino_ui_sessions::controller::mailbox::channel();
    let mut warm = WarmReadings::default();
    loop {
        controller.poll();
        if let Some(snapshot) = controller.workspace_observation().snapshot {
            details.poll_prewarm_details(
                snapshot,
                &reader.detail_workspace(),
                std::slice::from_ref(&session),
                Waker::noop(),
            );
            if details.prewarm_details_ready(snapshot, std::slice::from_ref(&session)) {
                details.admit_prewarmed_details(
                    Some(snapshot),
                    &service,
                    std::slice::from_ref(&session),
                    &mut inbox,
                    &mut warm,
                );
                if inbox.reading_available(&session) && !inbox.initial_history_loading(&session) {
                    break;
                }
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
    let (connection, daemon, workspace, directory) = registered_workspace_fixture(|_| {});
    let control = daemon.control();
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
            Err(error) if error.code != ErrorCode::Busy => panic!("{error:?}"),
            _ => {}
        }
        assert!(
            Instant::now() < deadline,
            "preexisting session did not open"
        );
        thread::sleep(Duration::from_millis(10));
    }
    let preferences = open_remote_preferences(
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
            &FileKey {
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
                line_ending: LineEnding::Lf,
                source_state: DraftSourceState::Deleted,
            },
        )
        .unwrap();
    connection.select(workspace.clone()).unwrap();
    wait_files(&connection, |view| view.scope.is_some());
    let editor = files_handle(&connection).editor(&workspace).unwrap();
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
    use morino_ui_files::editor::{EditorAction, EditorIntent};

    let (connection, daemon, key, directory) = registered_workspace_fixture(|root| {
        std::fs::write(root.join("draft.txt"), "on disk").unwrap();
    });
    let editor_for = |connection: &Connection| {
        connection.select(key.clone()).unwrap();
        let files = wait_files(connection, |view| view.scope.is_some());
        let model = wait_model(connection, |model| model.service.is_some());
        let sessions = wait_sessions_scoped(connection, |scoped| {
            scoped.scope.request == model.request && scoped.scope.service.is_some()
        });
        assert!(sessions.value.sessions.is_empty());
        (
            files_handle(connection).editor(&key).unwrap(),
            files.scope.unwrap(),
        )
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
    let preferences =
        open_remote_preferences(daemon.control(), &client_dir, key.backend.clone()).unwrap();
    let drafts =
        preferences.file_drafts(DraftScope::new(key.backend.clone(), key.workspace.clone()));
    let file_key = FileKey {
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

    let reopened = Connection::start_isolated_with(
        directory.path().join("d.sock"),
        client_dir,
        install_features(),
    )
    .unwrap();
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
    let control = daemon.control();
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
    morino_ui_workspace::registry::set_workspace_archived(
        client.requests(),
        &service,
        &archived,
        version,
        true,
    )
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
        .feature::<WorkspaceHandle>()
        .unwrap()
        .remove_project(RemoveProject {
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
    assert!(
        morino_ui_workspace::registry::archive::ArchiveLane::archives(client.requests().as_ref())
            .unwrap()
            .1
            .is_empty()
    );
    control
        .register_project(&root, "Worker again", None)
        .unwrap();
    let restored = control.registry_snapshot().unwrap();
    assert_eq!(restored.projects[0].id, project);
    assert!(restored.workspaces.is_empty());
    assert!(
        morino_ui_workspace::registry::archive::ArchiveLane::archives(client.requests().as_ref())
            .unwrap()
            .1
            .is_empty()
    );
    assert_eq!(std::fs::read(marker).unwrap(), b"keep me");
    connection.stop();
}

#[test]
fn draft_worktree_real_daemon_uses_isolated_root_and_preserves_source_checkout() {
    use morino_ui_workspace::runtime::WorktreeSource;

    fn git(root: &Path, args: &[&str]) -> String {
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
    let control = daemon.control();
    let service = control.daemon_service_id().unwrap();
    let model = wait_model(&connection, |m| {
        m.workspaces.iter().any(|row| row.key == key)
            && m.daemons
                .iter()
                .any(|row| row.connected && row.service.as_ref() == Some(&service))
    });
    assert!(model.selected.is_none());
    let source = WorktreeSource {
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
        .feature::<WorkspaceHandle>()
        .unwrap()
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
        use morino_ui_git::ipc::GitCancellation;

        let lane = control.registry_client_at(&service).unwrap();
        morino_ui_workspace::registry::set_project_archived(
            lane.requests(),
            &service,
            source.project.as_path(),
            registry.version.unwrap(),
            true,
        )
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
                .execute(GitOperation::Mutate(action), &GitCancellation::default())
                .unwrap();
            let GitOperationResult::Snapshot {
                mutation: Some(Err(error)),
                ..
            } = result
            else {
                panic!("archived project admitted Git checkout creation");
            };
            assert_eq!(error.code, ErrorCode::Rejected, "{error}");
        }
        assert!(!explicit.exists());
        assert!(!directory.path().join("data/worktrees").exists());
        let archived = control.registry_snapshot_at(&service).unwrap();
        assert!(archived.archived_projects.contains(&source.project));
        morino_ui_workspace::registry::set_project_archived(
            lane.requests(),
            &service,
            source.project.as_path(),
            archived.version.unwrap(),
            false,
        )
        .unwrap();
    }

    let result = connection
        .feature::<WorkspaceHandle>()
        .unwrap()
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
        format!("morino/{name}")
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
    let (connection, daemon, workspace, directory) = observed_workspace_fixture();
    wait_model(&connection, |model| model.service.is_some());
    let control = daemon.control();
    let root = directory.path().join("project").canonicalize().unwrap();
    let session_key = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("hinted-session"),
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
            Err(error) if error.code != ErrorCode::Busy => panic!("poll: {error:?}"),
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
    let core_loaded = wait_model(&connection, |model| {
        model.request == request && model.service.is_some()
    });
    let loaded = wait_sessions_scoped(&connection, |scoped| {
        scoped.scope.request == request
            && scoped.value.history.contains_key(&session_key)
            && scoped
                .value
                .sessions
                .iter()
                .any(|row| row.key == session_key && !row.transcript.is_empty())
    });
    assert!(loaded.value.history.contains_key(&session_key));

    // Once real UI reading_demand arrives with an empty visible set, pending
    // hints are reconciled and the un-demanded reading is parked.
    sessions_handle(&connection).set_reading_demand(
        core_loaded.request,
        core_loaded.service.clone(),
        HashSet::new(),
        None,
    );
    let reconciled = wait_sessions_scoped(&connection, |scoped| {
        scoped.scope.request == request && !scoped.value.history.contains_key(&session_key)
    });
    assert!(!reconciled.value.history.contains_key(&session_key));
    connection.stop();
}

#[test]
fn warm_workspace_switch_restores_readings_after_observation() {
    let (connection, daemon, workspace, directory) = observed_workspace_fixture();
    wait_model(&connection, |model| model.service.is_some());
    let control = daemon.control();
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
            session: SessionId::new(id),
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
                Err(error) if error.code != ErrorCode::Busy => {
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
        model.request == warm_a && model.status == Status::Observing
    });
    wait_sessions_scoped(&connection, |scoped| {
        scoped.scope.request == warm_a
            && keys
                .iter()
                .all(|key| scoped.value.history.contains_key(key))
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
    wait_sessions_scoped(&connection, |scoped| {
        scoped.scope.request == back
            && keys.iter().all(|key| {
                scoped.value.history.contains_key(key)
                    && scoped
                        .value
                        .sessions
                        .iter()
                        .any(|row| &row.key == key && !row.transcript.is_empty())
            })
    });
    connection.stop();
}

#[test]
fn attach_client_recovers_file_tree_after_daemon_starts_and_reconnects() {
    use morino_ui_settings::preferences::{Preferences, Update};

    let program = std::env::var_os("MORINO_TEST_DAEMON")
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
    let profile = LocalProfile::attach(&socket);
    let ready = Arc::new(AtomicBool::new(false));
    let connection = Connection::start_in_with(
        profile.clone(),
        client_dir.clone(),
        ready.clone(),
        install_features(),
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_time()
        .build()
        .unwrap();
    let pref_dir = client_dir.clone();
    let preferences = Preferences::start_with_local_retry_on(
        runtime.handle(),
        move || load_local_preferences(&pref_dir),
        open_profile_preferences(profile, client_dir),
    )
    .unwrap();
    files_handle(&connection).install_preferences(Arc::new(LocalFileTreePreferences(
        preferences.local_state(),
    )));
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
    let daemon = SpawnedDaemon::start(
        program,
        &socket,
        directory.path().join("data"),
        None,
        "attach-tree-test",
        "test",
    )
    .unwrap();
    let control = daemon.control();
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
    wait_model(&connection, |model| model.status == Status::Observing);
    let observing = wait_files(&connection, |view| {
        view.preferences_error.is_none()
            && view
                .tree
                .as_ref()
                .is_some_and(|tree| tree.children.iter().any(|child| child.name == "hello.txt"))
    });
    assert!(observing.error.is_none());
    assert!(matches!(preferences.take(), Some(Update::Recovered(_))));
    connection.stop();
}

/// A project folder without `.git` is an ordinary state: the pane receives
/// absence instead of an error, and creation completes without reopening it.
#[test]
fn git_onboarding_creates_a_repository_from_absence_without_reopening() {
    let (client, _daemon, _workspace, directory) = observed_workspace_fixture();
    // The fixture registers a plain project folder: no repository exists yet.
    let root = directory.path().join("project").canonicalize().unwrap();
    assert!(!root.join(".git").exists());

    let model = wait_model(&client, |m| {
        m.status == Status::Observing && m.service.is_some()
    });
    let _ = wait_git(&client, |v| v.scope.is_some());
    let git = git_handle(&client);
    git.set_demand(model.request, model.service.clone());
    let absent = wait_git(&client, |v| matches!(v.presence, GitPresence::Absent));
    assert!(absent.error.is_none(), "{:?}", absent.error);
    assert!(absent.overview.is_none());
    assert!(absent.setup_step().is_some());

    let intent = |view: &GitView, action| GitIntent {
        scope: view.scope.clone().unwrap(),
        generation: view.generation,
        action,
    };
    git.submit(intent(&absent, GitAction::Probe))
        .expect("probe is admitted");
    let probed = wait_git(&client, |v| v.probe.is_some());
    assert_eq!(
        probed.setup.branch,
        probed.probe.as_deref().unwrap().default_branch
    );

    git.submit(intent(
        &probed,
        GitAction::Init(GitInitRequest {
            initial_branch: "trunk".into(),
            identity: Some(GitIdentity {
                name: "Onboarding".into(),
                email: "onboarding@example.invalid".into(),
            }),
        }),
    ))
    .expect("creation is admitted");
    let created = wait_git(&client, |v| {
        matches!(v.presence, GitPresence::Repository)
            && v.probe
                .as_deref()
                .is_some_and(|probe| probe.identity.is_some())
    });
    assert!(created.setup.initialized);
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
        let _ = git.try_take();
        let view = git.snapshot().view;
        if view
            .overview
            .as_ref()
            .and_then(|overview| overview.status())
            .is_some_and(|status| !status.paths.is_empty())
        {
            break view;
        }
        if Instant::now() >= deadline {
            let view = git.snapshot().view;
            panic!(
                "changes not observed: presence={:?} overview={} snapshot={} diag={:?}",
                view.presence,
                view.overview.is_some(),
                view.snapshot.is_some(),
                view.diagnostic,
            );
        }
        thread::sleep(Duration::from_millis(10));
    };
    let paths = changed
        .overview
        .as_ref()
        .and_then(|overview| overview.status())
        .map(morino_ui_git::setup::commit_paths)
        .unwrap_or_default();
    assert!(!paths.is_empty());
    git.submit(intent(
        &changed,
        GitAction::FirstCommit {
            paths,
            message: "Initial commit".into(),
        },
    ))
    .expect("first commit is admitted");
    let committed = wait_git(&client, |v| {
        v.snapshot
            .as_ref()
            .is_some_and(|snapshot| !snapshot.value.log.is_empty())
    });
    assert!(
        committed.setup.refusal.is_none(),
        "{:?}",
        committed.setup.refusal
    );
    assert_eq!(
        committed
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
    git.submit(intent(
        &committed,
        GitAction::Mutate(GitMutation::SetIdentity {
            identity: GitIdentity {
                name: "Renamed".into(),
                email: "renamed@example.invalid".into(),
            },
        }),
    ))
    .expect("identity mutation is admitted");
    let refused = wait_git(&client, |v| {
        v.setup
            .refusal
            .as_deref()
            .is_some_and(|r| r.contains("already configured"))
    });
    assert!(refused.presence == GitPresence::Repository);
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
