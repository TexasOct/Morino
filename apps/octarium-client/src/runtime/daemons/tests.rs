use std::{
    task::Waker,
    thread,
    time::{Duration, Instant},
};

use octarium_api::{BackendId, ServiceId};
use octarium_ui_core::{
    ipc::outbound::{LinkHealth, LinkHealthSnapshot},
    runtime::reconnect::ReconnectState,
};
use octarium_ui_workspace::snapshot::{Snapshot, Status};

use super::commands::Command;
use super::*;
use crate::{
    daemon::{ProfileDraft, ProfileEdit, ProfileEndpoint, ProfileError, ProfileId, ProfileStore},
    runtime::{connection::Connection, workspace::backend::BackendOwner},
};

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
fn dead_link_closes_zombie_primary_lane_and_schedules_reconnect() {
    use octarium_wire::ids::{WireBackendId, WireServiceId};

    let directory = tempfile::tempdir().unwrap();
    let service = WireServiceId {
        backend: WireBackendId {
            value: "dead-link-test".into(),
        },
        epoch: 7,
    };
    let (_socket_dir, socket, server) =
        crate::ipc::fixtures::scripted_registry_daemon(service, || {});
    let mut worker = crate::runtime::tests::worker();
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
    drop(worker);
    server.join().unwrap();
}

#[test]
fn idle_daemon_registry_refreshes_when_remote_registry_advances() {
    use std::sync::{Arc, Mutex};

    use octarium_api::snapshots::{RegistrySnapshot, RegistryVersion};
    use octarium_domain::workspace::{ProjectId, ProjectMetadata};
    use octarium_protocol::Outcome;
    use octarium_wire::{
        catalog::WireRegistrySnapshot,
        ids::{WireBackendId, WireServiceId},
        lifecycle::OPERATION_REGISTRY_SNAPSHOT,
    };

    let initial = RegistrySnapshot {
        version: Some(RegistryVersion {
            generation: "gen-1".into(),
            revision: 1,
        }),
        ..Default::default()
    };
    let project_id =
        ProjectId::from_persisted_path(std::path::Path::new("/tmp/demo-repo")).unwrap();
    let updated = RegistrySnapshot {
        version: Some(RegistryVersion {
            generation: "gen-1".into(),
            revision: 2,
        }),
        projects: vec![ProjectMetadata {
            id: project_id.clone(),
            display_name: "demo-repo".into(),
            description: None,
        }],
        ..Default::default()
    };
    let current = Arc::new(Mutex::new(WireRegistrySnapshot::from(&initial)));
    let served = current.clone();
    let service_wire = WireServiceId {
        backend: WireBackendId {
            value: "idle-sync".into(),
        },
        epoch: 3,
    };
    let peer = crate::ipc::fixtures::ScriptedControl::with_registry_at(
        octarium_wire::registry::WireClientImport {
            schema: octarium_wire::WIRE_SCHEMA_VERSION,
            backend: WireBackendId {
                value: "idle-sync".into(),
            },
            format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
            bytes: vec![],
        },
        service_wire,
        move |request| {
            if request.name.as_str() == OPERATION_REGISTRY_SNAPSHOT {
                let body = serde_json::to_value(served.lock().unwrap().clone()).unwrap();
                return Some(Outcome::Completed { body });
            }
            None
        },
    );
    let service = peer.control.daemon_service_id().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let mut primary = BackendOwner::new(
        crate::management::LocalProfile::attach(peer.socket.clone()),
        directory.path().join("client"),
    );
    primary.install_test_control(peer.control.clone());

    let mut pool = DaemonPool::default();
    pool.set_primary_connected(service.clone(), &initial, None);
    let mut model = Snapshot::connecting(1);
    model.connected = true;
    assert!(pool.apply_primary_to_model(&mut model));
    assert!(model.projects.is_empty());

    *current.lock().unwrap() = WireRegistrySnapshot::from(&updated);
    pool.schedule_primary_registry_refresh_now();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _guard = runtime.enter();
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        pool.poll(
            &mut primary,
            None,
            &ReconnectState::default(),
            Some(&service.backend),
            &mut model,
            Waker::noop(),
        );
        if model.projects.iter().any(|p| p.id == project_id) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "idle daemon registry did not refresh"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(model.registry_version.as_ref().map(|v| v.revision), Some(2));
    assert!(
        model
            .daemons
            .iter()
            .any(|row| row.primary && row.projects.iter().any(|p| p.id == project_id))
    );
}
