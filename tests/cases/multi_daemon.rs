//! Multi-daemon pool, profile detach, and remote TCP workspace service suites.
use std::{
    sync::{Arc, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};

use octarium_client::{
    ClientControl, LocalDaemon, RemoteError,
    daemon::{ProfileDraft, ProfileEdit, ProfileEndpoint, ProfileId, ProfileStore},
    service_tests::{ClientInstaller, Connection, ProfileChange},
};
use octarium_service_tests::process::SpawnedDaemon;
use octarium_ui_core::ipc::async_runtime::block_on;
use octarium_ui_workspace::snapshot::{self, MemberFeedState, Snapshot, Status};
use octarium_wire::{catalog::WireWorkspaceDefinition, ids::WirePath};

fn install_git() -> ClientInstaller {
    Box::new(|env, owner, workers| {
        let (handle, feature) = octarium_ui_git::plugin::install(env)?;
        owner.git = Some(handle);
        workers.register(feature);
        Ok(())
    })
}

fn wait_git(
    connection: &Connection,
    predicate: impl Fn(&octarium_ui_git::reader::GitView) -> bool,
) -> octarium_ui_git::reader::GitView {
    let git = connection
        .feature::<octarium_ui_git::runtime::GitHandle>()
        .expect("git feature installed");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let _ = git.try_take();
        let view = git.snapshot().view;
        if predicate(&view) {
            return view;
        }
        assert!(
            Instant::now() < deadline,
            "multi-daemon git snapshot deadline"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_snapshot(connection: &Connection, predicate: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(model) = connection.take()
            && predicate(&model)
        {
            return model;
        }
        assert!(Instant::now() < deadline, "multi-daemon snapshot deadline");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn multi_daemon_pool_keeps_host_projects_separate_and_isolates_failures() {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("multi-daemon-")
        .tempdir_in("/tmp")
        .unwrap();
    let shared_project = directory.path().join("shared-project");
    std::fs::create_dir_all(&shared_project).unwrap();
    let canonical_project = shared_project.canonicalize().unwrap();

    let socket_a = directory.path().join("a.sock");
    let socket_b = directory.path().join("b.sock");
    let _daemon_a = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program.clone(),
            &socket_a,
            directory.path().join("data-a"),
            None,
            "multi-daemon-test",
            "test",
        )
        .unwrap(),
    );
    let daemon_b = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program,
            &socket_b,
            directory.path().join("data-b"),
            None,
            "multi-daemon-test",
            "test",
        )
        .unwrap(),
    );

    let control_a = _daemon_a.control();
    let control_b = daemon_b.control();
    control_a
        .register_project(&canonical_project, "Shared", None)
        .unwrap();
    control_b
        .register_project(&canonical_project, "Shared", None)
        .unwrap();
    let ws_a = control_a
        .register_workspace(WireWorkspaceDefinition {
            id: "shared-workspace".into(),
            project: WirePath::from_path(&canonical_project).unwrap(),
            checkout: None,
            name: "Workspace A".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    let ws_b = control_b
        .register_workspace(WireWorkspaceDefinition {
            id: "shared-workspace".into(),
            project: WirePath::from_path(&canonical_project).unwrap(),
            checkout: None,
            name: "Workspace B".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();
    assert_ne!(ws_a.backend, ws_b.backend);
    assert_eq!(ws_a.workspace, ws_b.workspace);

    let client_dir = directory.path().join("client");
    let store = ProfileStore::new(client_dir.clone()).unwrap();
    let remote_id = ProfileId::parse("remote-b").unwrap();
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: remote_id.clone(),
                configuration: ProfileDraft {
                    label: "Host B".into(),
                    endpoint: ProfileEndpoint::Unix {
                        socket: socket_b.clone(),
                    },
                },
            },
        )
        .unwrap();

    let connection = Connection::start_isolated(socket_a, client_dir).unwrap();
    let initial = wait_snapshot(&connection, |model| {
        model.connected && model.daemons.len() == 3
    });
    assert!(initial.link_health.is_some());
    assert_eq!(initial.daemons[0].key, snapshot::LOCAL_DAEMON_ROW);
    assert!(initial.daemons[0].service.is_none() && initial.daemons[0].projects.is_empty());
    assert!(initial.daemons[1].primary && initial.daemons[1].connected);
    assert!(!initial.daemons[2].primary && !initial.daemons[2].connected);

    let reply = connection.connect_daemon(remote_id.clone()).unwrap();
    reply
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();

    let both = wait_snapshot(&connection, |model| {
        [&ws_a, &ws_b].iter().all(|key| {
            model
                .daemon_for_backend(&key.backend)
                .is_some_and(|row| row.connected)
        })
    });
    // Both daemons registered the exact same local directory path, yet their
    // projects remain separate host-scoped resources.
    let projects_a = both.projects_for_backend(&ws_a.backend);
    let projects_b = both.projects_for_backend(&ws_b.backend);
    assert_eq!(projects_a.len(), 1);
    assert_eq!(projects_b.len(), 1);
    assert_eq!(
        both.daemon_for_backend(&ws_a.backend).unwrap().workspaces[0].key,
        ws_a
    );
    assert_eq!(
        both.daemon_for_backend(&ws_b.backend).unwrap().workspaces[0].key,
        ws_b
    );

    // Neither workspace needs to be selected for either daemon's feed to go live.
    let background = wait_snapshot(&connection, |model| {
        [&ws_a, &ws_b].iter().all(|key| {
            model
                .daemon_for_backend(&key.backend)
                .is_some_and(|row| row.member_feed == MemberFeedState::Live)
        }) && model.member_activity.contains_key(&ws_a)
            && model.member_activity.contains_key(&ws_b)
    });
    assert!(background.selected.is_none());
    assert!(background.service.is_none());

    // Selecting a workspace on daemon B switches observation to B while A stays connected.
    let select_req = connection.select(ws_b.clone()).unwrap();
    let observing_b = wait_snapshot(&connection, |model| {
        model.request == select_req
            && model.status == Status::Observing
            && model.selected.as_ref() == Some(&ws_b)
    });
    assert_eq!(observing_b.service.as_ref().unwrap().backend, ws_b.backend);
    assert!(
        observing_b
            .daemon_for_backend(&ws_a.backend)
            .unwrap()
            .connected
    );
    assert!(
        observing_b
            .daemon_for_backend(&ws_b.backend)
            .unwrap()
            .connected
    );

    // Creating a workspace for the shared project path on daemon B routes to B only.
    let created_rx = connection
        .create_workspace(
            observing_b.request,
            observing_b.registry_service.clone().unwrap(),
            projects_b[0].id.clone(),
            "Created On B".into(),
            None,
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let created_key = loop {
        if let Some(result) = created_rx.lock().unwrap().take() {
            break result.unwrap().0;
        }
        assert!(Instant::now() < deadline, "create_workspace on B deadline");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(created_key.backend, ws_b.backend);
    let after_create = wait_snapshot(&connection, |model| {
        model
            .daemon_for_backend(&ws_b.backend)
            .is_some_and(|d| d.workspaces.iter().any(|w| w.key == created_key))
    });
    assert_eq!(
        after_create
            .daemon_for_backend(&ws_a.backend)
            .unwrap()
            .workspaces
            .len(),
        1
    );
    assert_eq!(
        after_create
            .daemon_for_backend(&ws_b.backend)
            .unwrap()
            .workspaces
            .len(),
        2
    );

    // Explicit disconnect removes only daemon B; reload keeps A connected.
    connection.disconnect_daemon(remote_id.clone()).unwrap();
    let after_disconnect = wait_snapshot(&connection, |model| {
        model
            .daemons
            .iter()
            .find(|d| d.id.as_ref() == Some(&remote_id))
            .is_some_and(|d| !d.connected && d.member_feed == MemberFeedState::Stale)
    });
    assert!(after_disconnect.member_activity.contains_key(&ws_b));
    assert_eq!(
        after_disconnect
            .daemon_for_backend(&ws_a.backend)
            .unwrap()
            .member_feed,
        MemberFeedState::Live,
    );
    assert!(
        after_disconnect
            .daemon_for_backend(&ws_a.backend)
            .unwrap()
            .connected
    );

    // Reconnect B without touching A or replacing the selected key.
    assert_eq!(after_disconnect.selected.as_ref(), Some(&ws_b));
    assert_eq!(after_disconnect.status, Status::ObservationUnavailable);
    assert!(after_disconnect.service.is_none());
    connection
        .connect_daemon(remote_id.clone())
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    connection.reload_daemons().unwrap();
    wait_snapshot(&connection, |model| {
        [&ws_a, &ws_b].iter().all(|key| {
            model
                .daemon_for_backend(&key.backend)
                .is_some_and(|row| row.connected && row.member_feed == MemberFeedState::Live)
        }) && model.status == Status::Observing
            && model.selected.as_ref() == Some(&ws_b)
            && model
                .service
                .as_ref()
                .is_some_and(|service| service.backend == ws_b.backend)
    });

    // A label edit preserves both the pin and the selected observation.
    let catalog = connection
        .load_daemon_profiles()
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    let record = catalog.get(&remote_id).unwrap();
    let mut configuration = record.configuration.clone();
    configuration.label = "Renamed B".into();
    let edited = connection
        .edit_daemon_profiles(
            catalog.revision,
            ProfileChange::Update(remote_id.clone(), configuration),
        )
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(
        edited.get(&remote_id).unwrap().expected_backend.as_ref(),
        Some(&ws_b.backend)
    );
    wait_snapshot(&connection, |model| {
        model
            .daemon_for_backend(&ws_b.backend)
            .is_some_and(|row| row.connected && row.label == "Renamed B")
            && model.status == Status::Observing
            && model.selected.as_ref() == Some(&ws_b)
    });

    // Removing the selected host withdraws its observation, without touching either daemon.
    connection
        .edit_daemon_profiles(edited.revision, ProfileChange::Remove(remote_id.clone()))
        .unwrap()
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    let after_remove = wait_snapshot(&connection, |model| {
        model
            .daemons
            .iter()
            .all(|row| row.id.as_ref() != Some(&remote_id))
            && model.selected.as_ref() == Some(&ws_b)
            && model.status == Status::ObservationUnavailable
            && model.service.is_none()
            && model
                .registry_service
                .as_ref()
                .is_none_or(|service| service.backend != ws_b.backend)
            && !model.member_activity.contains_key(&ws_b)
    });
    assert!(
        after_remove
            .daemon_for_backend(&ws_a.backend)
            .unwrap()
            .connected
    );
    assert!(control_b.registry().is_ok());
    daemon_b.shutdown();
    connection.stop();
}

#[test]
fn removing_startup_profile_detaches_without_stopping_daemon_or_claiming_local() {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("startup-profile-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = directory.path().join("d.sock");
    let daemon = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program,
            &socket,
            directory.path().join("data"),
            None,
            "startup-profile-test",
            "test",
        )
        .unwrap(),
    );
    let control = daemon.control();
    let service = control.daemon_service_id().unwrap();
    let client = directory.path().join("client");
    let store = ProfileStore::new(client.clone()).unwrap();
    let startup = ProfileId::parse("startup-host").unwrap();
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: startup.clone(),
                configuration: ProfileDraft {
                    label: "Startup host".into(),
                    endpoint: ProfileEndpoint::Unix { socket },
                },
            },
        )
        .unwrap();
    let mut bootstrap = octarium_client::daemon::ProfileConnections::new(store.clone());
    bootstrap.connect(&startup).unwrap();
    bootstrap.disconnect(&startup);
    let connection = Connection::start_with_profile(
        store.local_profile(&startup).unwrap(),
        client,
        Some(startup.clone()),
        Arc::new(AtomicBool::new(true)),
        Box::new(|_, _, _| Ok(())),
    )
    .unwrap();
    let online = wait_snapshot(&connection, |model| {
        model.daemons.iter().any(|row| {
            row.id.as_ref() == Some(&startup)
                && row.service.as_ref() == Some(&service)
                && row.connected
        })
    });
    let local = &online.daemons[0];
    assert_eq!(local.key, snapshot::LOCAL_DAEMON_ROW);
    assert!(!local.primary && !local.connected && local.service.is_none());
    assert!(local.registry_version.is_none() && local.projects.is_empty());
    let catalog = connection
        .load_daemon_profiles()
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(catalog.get(&startup).is_some());
    let catalog = connection
        .edit_daemon_profiles(catalog.revision, ProfileChange::Remove(startup.clone()))
        .unwrap()
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    assert!(catalog.get(&startup).is_none());
    let detached = wait_snapshot(&connection, |model| {
        model.daemons.len() == 1 && model.daemons[0].key == snapshot::LOCAL_DAEMON_ROW
    });
    assert!(detached.daemons[0].id.is_none() && !detached.daemons[0].connected);
    assert!(detached.registry_service.is_none());
    assert!(control.registry_snapshot_at(&service).is_ok());
    connection.stop();
}

#[test]
fn remote_url_daemon_connects_over_tcp_and_serves_workspace_without_auth() {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("remote-tcp-")
        .tempdir_in("/tmp")
        .unwrap();
    let project_b = directory.path().join("project-b");
    std::fs::create_dir_all(&project_b).unwrap();
    let canonical_b = project_b.canonicalize().unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(&canonical_b)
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
    std::fs::write(canonical_b.join("remote.txt"), "from backend B\n").unwrap();
    git(&["add", "remote.txt"]);
    git(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@example.test",
        "commit",
        "--no-gpg-sign",
        "-m",
        "remote git fixture",
    ]);

    let probe_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe_listener.local_addr().unwrap().port();
    drop(probe_listener);

    let socket_a = directory.path().join("a.sock");
    let socket_b = directory.path().join("b.sock");
    let _daemon_a = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program.clone(),
            &socket_a,
            directory.path().join("data-a"),
            None,
            "remote-tcp-test",
            "test",
        )
        .unwrap(),
    );
    let remote_listen = format!("tcp://127.0.0.1:{port}");
    let daemon_b = SpawnedDaemon::from_local(
        LocalDaemon::start_with_environment(
            program,
            &socket_b,
            directory.path().join("data-b"),
            None,
            "remote-tcp-test",
            "test",
            &[("OCTARIUM_LISTEN_REMOTE", remote_listen.as_str())],
        )
        .unwrap(),
    );

    let control_b = daemon_b.control();
    control_b
        .register_project(&canonical_b, "Remote Project", None)
        .unwrap();
    let ws_b = control_b
        .register_workspace(WireWorkspaceDefinition {
            id: "ws-remote".into(),
            project: WirePath::from_path(&canonical_b).unwrap(),
            checkout: None,
            name: "Remote Workspace".into(),
            sessions: vec![],
        })
        .unwrap()
        .workspace
        .to_api()
        .unwrap();

    let client_dir = directory.path().join("client");
    let connection = Connection::start_isolated_with(socket_a, client_dir, install_git()).unwrap();
    wait_snapshot(&connection, |model| model.connected);

    let remote_id = ProfileId::parse("tcp-host-b").unwrap();
    let reply = connection
        .add_daemon_url(
            remote_id.clone(),
            "Host B (TCP)".into(),
            format!("tcp://127.0.0.1:{port}"),
        )
        .unwrap();
    reply
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();

    let connected = wait_snapshot(&connection, |model| {
        model
            .daemon_for_backend(&ws_b.backend)
            .is_some_and(|row| row.connected)
    });
    let row_b = connected.daemon_for_backend(&ws_b.backend).unwrap();
    let service = row_b.service.as_ref().unwrap();
    let version = row_b.registry_version.as_ref().unwrap();
    let project = &row_b.projects[0].id;
    let tcp = ClientControl::connect_remote(
        "127.0.0.1",
        port,
        Some(service.backend.as_str().to_owned()),
        "host-test",
        "test",
    )
    .unwrap();
    let lane = tcp.registry_client_at(service).unwrap();
    assert!(matches!(
        tcp.local_tls_settings(service, Some(true)),
        Err(RemoteError::Operation(error)) if error.code == octarium_api::ErrorCode::Rejected
    ));
    assert!(matches!(
        control_b.local_tls_settings(service, None),
        Err(RemoteError::Operation(error)) if error.code == octarium_api::ErrorCode::Unsupported
    ));
    assert!(
        octarium_ui_workspace::registry::set_host_name(
            lane.requests(),
            service,
            version.clone(),
            "Forbidden".into(),
        )
        .unwrap_err()
        .to_string()
        .contains("requires an authenticated local connection")
    );
    assert!(
        octarium_ui_workspace::registry::set_project_archived(
            lane.requests(),
            service,
            project.as_path(),
            version.clone(),
            true,
        )
        .unwrap_err()
        .to_string()
        .contains("requires an authenticated local connection")
    );
    let unchanged = control_b.registry_snapshot().unwrap();
    assert_eq!(unchanged.version.as_ref(), Some(version));
    assert!(unchanged.host_name.is_none() && unchanged.archived_projects.is_empty());
    assert_eq!(
        row_b.endpoint,
        snapshot::DaemonEndpointSummary::Remote {
            host: "127.0.0.1".into(),
            port,
        }
    );
    assert_eq!(row_b.workspaces.len(), 1);
    assert_eq!(row_b.workspaces[0].key, ws_b);

    let select_req = connection.select(ws_b.clone()).unwrap();
    let observing_b = wait_snapshot(&connection, |model| {
        model.request == select_req
            && model.status == Status::Observing
            && model.selected.as_ref() == Some(&ws_b)
    });
    assert_eq!(observing_b.service.as_ref().unwrap().backend, ws_b.backend);
    assert!(observing_b.link_health.is_some());

    // A workspace lease on the development TCP listener is not authentication.
    let lane = connection
        .workspace_lane(&ws_b)
        .expect("observed workspace lane");
    let links = block_on(async {
        tokio::time::timeout(
            Duration::from_secs(5),
            octarium_ui_browser::ipc::browser_links(
                lane.requests(),
                lane.key(),
                octarium_api::workspace::BrowserLinksAction::List,
            ),
        )
        .await
        .expect("workspace links reply")
        .map_err(RemoteError::from)
    });
    assert!(matches!(
        links,
        Err(RemoteError::Operation(error))
            if error.code == octarium_api::ErrorCode::Denied
    ));

    use octarium_api::git::{GitCommitTarget, GitDiffContent, GitGraphQuery};
    use octarium_ui_git::reader::{GitAction, GitIntent, GitView};
    let git = connection
        .feature::<octarium_ui_git::runtime::GitHandle>()
        .unwrap();
    git.set_demand(select_req, observing_b.service);
    let ready = wait_git(&connection, |view| {
        view.scope.is_some() && view.status().is_some()
    });
    let read = |view: &GitView, action| {
        git.submit(GitIntent {
            scope: view.scope.clone().unwrap(),
            generation: view.generation,
            action,
        })
        .unwrap();
        let result = wait_git(&connection, |m| {
            m.generation > view.generation && !m.loading
        });
        assert!(result.error.is_none(), "{:?}", result.error);
        assert!(result.graph_error.is_none(), "{:?}", result.graph_error);
        result
    };
    let graph = read(
        &ready,
        GitAction::Graph(GitGraphQuery {
            filter: Default::default(),
            cursor: None,
            limit: 10,
            topology: false,
        }),
    );
    let page = graph.graph.as_ref().unwrap();
    assert_eq!(page.workspace, ws_b);
    assert_eq!(page.service.backend, ws_b.backend);
    assert_eq!(page.value.commits[0].subject, "remote git fixture");
    let target = GitCommitTarget {
        workspace: page.workspace.clone(),
        service: page.service.clone(),
        repository: page.repository.clone(),
        commit: page.value.commits[0].clone(),
        range_base: None,
    };
    let details = read(&graph, GitAction::Changes(target.clone()));
    let file = details.changes.as_ref().unwrap().files[0].clone();
    assert_eq!(file.path.as_bytes(), b"remote.txt");
    let diff = read(&details, GitAction::Diff(target, file, false));
    assert!(
        matches!(&diff.diff.unwrap().content, GitDiffContent::Sides { patch, .. } if patch.contains("+from backend B"))
    );
    connection.stop();
}
