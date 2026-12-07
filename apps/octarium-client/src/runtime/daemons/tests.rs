use std::thread;

mod local_tls;

use octarium_wire::{catalog::WireWorkspaceDefinition, ids::WirePath};

use super::*;
use crate::{
    LocalDaemon,
    daemon::{ProfileDraft, ProfileEdit, ProfileEndpoint, ProfileId, ProfileStore},
};

struct DaemonGuard(Option<LocalDaemon>);
impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(daemon) = self.0.take() {
            daemon.shutdown();
        }
    }
}

fn install_git() -> octarium_ui_runtime::feature::FeatureInstaller {
    Box::new(|env, handles, registry| {
        let (handle, feature) = octarium_ui_git::runtime::install(env)?;
        handles.insert(handle);
        registry.register(feature);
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
fn dead_link_requires_suspect_and_three_misses() {
    let snap = |health, misses| {
        Some(LinkHealthSnapshot {
            health,
            consecutive_misses: misses,
            last_round_trip: None,
        })
    };
    assert!(!is_dead_link(None));
    assert!(!is_dead_link(snap(LinkHealth::Unverified, 5)));
    assert!(!is_dead_link(snap(LinkHealth::Responsive, 5)));
    assert!(!is_dead_link(snap(LinkHealth::ControlCongested, 5)));
    assert!(!is_dead_link(snap(LinkHealth::Closed, 5)));
    assert!(!is_dead_link(snap(LinkHealth::Suspect, 2)));
    assert!(is_dead_link(snap(LinkHealth::Suspect, 3)));
    assert!(is_dead_link(snap(LinkHealth::Suspect, 4)));
}

fn settle_pool_until(
    pool: &mut DaemonPool,
    primary: &mut BackendOwner,
    mut done: impl FnMut(&DaemonPool) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut model = Snapshot::connecting(1);
    loop {
        pool.poll(
            primary,
            None,
            &ReconnectState::default(),
            None,
            &mut model,
            Waker::noop(),
        );
        if done(pool) {
            return;
        }
        assert!(Instant::now() < deadline, "daemon dial settlement deadline");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn secondary_dial_does_not_publish_after_registration_is_replaced() {
    use octarium_wire::ids::{WireBackendId, WireServiceId};

    for pinned in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let client_directory = root.path().join("client");
        let store = ProfileStore::new(client_directory.clone()).unwrap();
        let id = ProfileId::parse("secondary").unwrap();
        let backend = BackendId::parse("secondary-backend").unwrap();
        let service = ServiceId { backend, epoch: 7 };
        let mut primary = BackendOwner::new(
            crate::management::LocalProfile::attach(root.path().join("primary.sock")),
            client_directory,
        );
        let (socket_dir, socket, server) = crate::ipc::fixtures::scripted_registry_daemon(
            WireServiceId {
                backend: WireBackendId {
                    value: service.backend.as_str().into(),
                },
                epoch: service.epoch,
            },
            {
                let store = store.clone();
                let id = id.clone();
                move || {
                    let catalog = store.load().unwrap();
                    let configuration = catalog.get(&id).unwrap().configuration.clone();
                    let removed = store
                        .edit(catalog.revision, ProfileEdit::Remove { id: id.clone() })
                        .unwrap();
                    // Even an identical ID, label and endpoint are a new registration.
                    store
                        .edit(
                            removed.revision,
                            ProfileEdit::Add {
                                id: id.clone(),
                                configuration,
                            },
                        )
                        .unwrap();
                }
            },
        );
        let added = store
            .edit(
                0,
                ProfileEdit::Add {
                    id: id.clone(),
                    configuration: ProfileDraft {
                        label: "Secondary".into(),
                        endpoint: ProfileEndpoint::Unix { socket },
                    },
                },
            )
            .unwrap();
        if pinned {
            store
                .validate_dial(added.get(&id).unwrap(), &service.backend)
                .unwrap();
        }
        let mut pool = DaemonPool::default();
        let result = if pinned {
            // A previously pinned registration is dialed automatically on reload.
            pool.handle_command(Command::Reload, &primary);
            settle_pool_until(&mut pool, &mut primary, |pool| pool.dials.is_empty());
            pool.secondary[0].error.clone().map_or(Ok(()), Err)
        } else {
            let (result, response) = std::sync::mpsc::sync_channel(1);
            pool.handle_command(
                Command::Connect {
                    id: id.clone(),
                    result,
                },
                &primary,
            );
            settle_pool_until(&mut pool, &mut primary, |pool| pool.dials.is_empty());
            response.try_recv().unwrap()
        };
        assert_eq!(result, Err(ProfileError::Conflict.to_string()));
        assert!(!pool.has_connected_service(&service));
        assert!(
            store
                .load()
                .unwrap()
                .get(&id)
                .unwrap()
                .expected_backend
                .is_none()
        );
        server.join().unwrap();
        drop(socket_dir);
    }
}

#[test]
fn stalled_secondary_dial_does_not_block_other_hosts_or_publish_after_disconnect() {
    use std::sync::mpsc::sync_channel;

    use octarium_wire::ids::{WireBackendId, WireServiceId};

    let root = tempfile::tempdir().unwrap();
    let client_directory = root.path().join("client");
    let store = ProfileStore::new(client_directory.clone()).unwrap();
    let mut primary = BackendOwner::new(
        crate::management::LocalProfile::attach(root.path().join("primary.sock")),
        client_directory,
    );
    let wire_service = |name: &str| WireServiceId {
        backend: WireBackendId { value: name.into() },
        epoch: 7,
    };
    let (entered, blocked) = sync_channel(1);
    let (release, resume) = sync_channel(1);
    let (_slow_dir, slow_socket, slow_server) =
        crate::ipc::fixtures::scripted_registry_daemon(wire_service("slow"), move || {
            entered.send(()).unwrap();
            let _ = resume.recv_timeout(Duration::from_secs(5));
        });
    let (_fast_dir, fast_socket, fast_server) =
        crate::ipc::fixtures::scripted_registry_daemon(wire_service("fast"), || {});
    let mut pool = DaemonPool::default();
    let add_and_dial = |pool: &mut DaemonPool, name: &str, socket| {
        let id = ProfileId::parse(name).unwrap();
        store
            .edit(
                store.load().unwrap().revision,
                ProfileEdit::Add {
                    id: id.clone(),
                    configuration: ProfileDraft {
                        label: name.into(),
                        endpoint: ProfileEndpoint::Unix { socket },
                    },
                },
            )
            .unwrap();
        let (result, response) = sync_channel(1);
        pool.handle_command(
            Command::Connect {
                id: id.clone(),
                result,
            },
            &primary,
        );
        (id, response)
    };
    let (slow, slow_reply) = add_and_dial(&mut pool, "slow", slow_socket);
    blocked.recv_timeout(Duration::from_secs(3)).unwrap();
    let (_, fast_reply) = add_and_dial(&mut pool, "fast", fast_socket);
    let fast_service = ServiceId {
        backend: BackendId::parse("fast").unwrap(),
        epoch: 7,
    };
    settle_pool_until(&mut pool, &mut primary, |pool| {
        pool.has_connected_service(&fast_service)
    });
    assert_eq!(fast_reply.try_recv().unwrap(), Ok(()));
    assert!(matches!(
        slow_reply.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    pool.handle_command(Command::Disconnect { id: slow.clone() }, &primary);
    assert_eq!(
        slow_reply.try_recv().unwrap(),
        Err("Daemon connection was disconnected".into())
    );
    release.send(()).unwrap();
    settle_pool_until(&mut pool, &mut primary, |pool| pool.dials.is_empty());
    let slow_service = ServiceId {
        backend: BackendId::parse("slow").unwrap(),
        epoch: 7,
    };
    assert!(!pool.has_connected_service(&slow_service));
    assert!(pool.has_connected_service(&fast_service));
    assert!(
        store
            .load()
            .unwrap()
            .get(&slow)
            .unwrap()
            .expected_backend
            .is_none()
    );
    pool.disconnect_all();
    slow_server.join().unwrap();
    fast_server.join().unwrap();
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
    let _daemon_a = DaemonGuard(Some(
        LocalDaemon::start(
            program.clone(),
            &socket_a,
            directory.path().join("data-a"),
            None,
            "multi-daemon-test",
            "test",
        )
        .unwrap(),
    ));
    let mut daemon_b = DaemonGuard(Some(
        LocalDaemon::start(
            program,
            &socket_b,
            directory.path().join("data-b"),
            None,
            "multi-daemon-test",
            "test",
        )
        .unwrap(),
    ));

    let control_a = _daemon_a.0.as_ref().unwrap().control();
    let control_b = daemon_b.0.as_ref().unwrap().control();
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
        .feature::<crate::runtime::WorkspaceHandle>()
        .unwrap()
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
    daemon_b.0.take().unwrap().shutdown();
    connection.stop();
}

#[test]
fn host_profile_crud_works_offline_and_refuses_stale_edits() {
    let dir = tempfile::tempdir().unwrap();
    let client = dir.path().join("client");
    let socket = dir.path().join("offline.sock");
    let connection = Connection::start_isolated(socket, client.clone()).unwrap();
    let timeout = Duration::from_secs(10);
    let empty = connection
        .load_daemon_profiles()
        .unwrap()
        .recv_timeout(timeout)
        .unwrap()
        .unwrap();
    assert!(empty.profiles.is_empty());
    let draft = ProfileDraft::from_url("Offline host", "tcp://127.0.0.1:32123").unwrap();
    let added = connection
        .edit_daemon_profiles(empty.revision, ProfileChange::Add(draft))
        .unwrap()
        .recv_timeout(timeout)
        .unwrap()
        .unwrap();
    let record = &added.profiles[0];
    let id = record.id.clone();
    assert!(record.expected_backend.is_none());
    wait_snapshot(&connection, |model| {
        model.daemons.iter().any(|row| {
            row.id.as_ref() == Some(&id)
                && !row.connected
                && !row.connecting
                && row.connect_supported
        })
    });
    let edited = connection
        .edit_daemon_profiles(
            added.revision,
            ProfileChange::Update(
                id.clone(),
                ProfileDraft::from_url("Edited", "tcp://127.0.0.1:32124").unwrap(),
            ),
        )
        .unwrap()
        .recv_timeout(timeout)
        .unwrap()
        .unwrap();
    assert_eq!(edited.get(&id).unwrap().configuration.label, "Edited");
    let stale = connection
        .edit_daemon_profiles(added.revision, ProfileChange::Remove(id.clone()))
        .unwrap()
        .recv_timeout(timeout)
        .unwrap();
    assert_eq!(stale.unwrap_err(), ProfileError::Conflict.to_string());
    let removed = connection
        .edit_daemon_profiles(edited.revision, ProfileChange::Remove(id))
        .unwrap()
        .recv_timeout(timeout)
        .unwrap()
        .unwrap();
    assert!(removed.profiles.is_empty());
    assert_eq!(ProfileStore::new(client).unwrap().load().unwrap(), removed);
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
    let _daemon = DaemonGuard(Some(
        LocalDaemon::start(
            program,
            &socket,
            directory.path().join("data"),
            None,
            "startup-profile-test",
            "test",
        )
        .unwrap(),
    ));
    let control = _daemon.0.as_ref().unwrap().control();
    let service = control.daemon_service_id().unwrap();
    let client = directory.path().join("client");
    let store = ProfileStore::new(client.clone()).unwrap();
    let startup = ProfileId::parse("startup-host").unwrap();
    let catalog = store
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
    store
        .validate_dial(catalog.get(&startup).unwrap(), &service.backend)
        .unwrap();
    let connection = Connection::start_with_profile(
        store.local_profile(&startup).unwrap(),
        client,
        Some(startup.clone()),
        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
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
fn dead_link_closes_zombie_primary_lane_and_schedules_reconnect() {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("dead-link-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = directory.path().join("d.sock");
    let _daemon = DaemonGuard(Some(
        LocalDaemon::start(
            program,
            &socket,
            directory.path().join("data"),
            None,
            "dead-link-test",
            "test",
        )
        .unwrap(),
    ));
    let mut worker = crate::runtime::tests::session_closing::worker();
    worker.backend = BackendOwner::new(
        crate::management::LocalProfile::attach(socket),
        directory.path().join("client"),
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    worker
        .connect(1)
        .unwrap_or_else(|error| panic!("{}", error.detail));
    assert!(worker.model.connected);
    let control = worker.backend.control().unwrap().client().clone();
    assert!(
        worker.poll_link_health_and_daemons(Some(LinkHealthSnapshot {
            health: LinkHealth::Suspect,
            consecutive_misses: DEAD_LINK_MISSES,
            last_round_trip: None,
        }))
    );
    assert!(control.closed_reason().is_some());
    assert!(!worker.model.connected);
    assert_eq!(worker.model.status, Status::ObservationUnavailable);
    assert!(worker.model.reconnect.active);
    assert_eq!(worker.model.reconnect.attempts, 1);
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
    let _daemon_a = DaemonGuard(Some(
        LocalDaemon::start(
            program.clone(),
            &socket_a,
            directory.path().join("data-a"),
            None,
            "remote-tcp-test",
            "test",
        )
        .unwrap(),
    ));
    let remote_listen = format!("tcp://127.0.0.1:{port}");
    let _daemon_b = DaemonGuard(Some(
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
    ));

    let control_b = _daemon_b.0.as_ref().unwrap().control();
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
        Err(crate::RemoteError::Operation(error)) if error.code == octarium_api::ErrorCode::Rejected
    ));
    assert!(matches!(
        control_b.local_tls_settings(service, None),
        Err(crate::RemoteError::Operation(error)) if error.code == octarium_api::ErrorCode::Unsupported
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
    let links = crate::async_runtime::block_on(async {
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            octarium_ui_browser::ipc::browser_links(
                lane.requests(),
                lane.key(),
                octarium_api::workspace::BrowserLinksAction::List,
            ),
        )
        .await
        .expect("workspace links reply")
        .map_err(crate::ipc::remote::RemoteError::from)
    });
    assert!(matches!(
        links,
        Err(crate::ipc::remote::RemoteError::Operation(error))
            if error.code == octarium_api::error::ErrorCode::Denied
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
