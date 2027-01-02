use std::{
    path::Path,
    task::Waker,
    thread,
    time::{Duration, Instant},
};

use morino_api::{BackendId, ServiceId, SessionKey, WorkspaceKey};
use morino_domain::{SessionId, workspace::WorkspaceId};
use morino_ui_core::{
    ipc::outbound::{LinkHealth, LinkHealthSnapshot},
    runtime::{
        activity::{ClientActivityMode, PlatformSignal, PlatformSyncPolicy},
        reconnect::ReconnectState,
    },
};
use morino_ui_workspace::snapshot::{Snapshot, Status};
use morino_wire::{
    catalog::WireRegistrySnapshot,
    ids::{WireBackendId, WireServiceId},
    lifecycle::OPERATION_REGISTRY_SNAPSHOT,
};
use tokio::runtime::Builder;

use super::{commands::Command, *};
use crate::{
    daemon::{ProfileDraft, ProfileEdit, ProfileEndpoint, ProfileError, ProfileId, ProfileStore},
    ipc::fixtures::ScriptedControl,
    management::LocalProfile,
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
            wake_probe_active: false,
            wake_verified_seq: 0,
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
            ClientActivityMode::ForegroundActive,
            &PlatformSyncPolicy::desktop(),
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
    for pinned in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let client_directory = root.path().join("client");
        let store = ProfileStore::new(client_directory.join("hosts")).unwrap();
        let id = ProfileId::parse("secondary").unwrap();
        let backend = BackendId::parse("secondary-backend").unwrap();
        let service = ServiceId { backend, epoch: 7 };
        let mut primary = BackendOwner::new(
            LocalProfile::attach(root.path().join("primary.sock")),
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

    let root = tempfile::tempdir().unwrap();
    let client_directory = root.path().join("client");
    let store = ProfileStore::new(client_directory.join("hosts")).unwrap();
    let mut primary = BackendOwner::new(
        LocalProfile::attach(root.path().join("primary.sock")),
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
    assert_eq!(
        ProfileStore::new(client.join("hosts"))
            .unwrap()
            .load()
            .unwrap(),
        removed
    );
    connection.stop();
}

#[test]
fn dead_link_closes_zombie_primary_lane_and_schedules_reconnect() {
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
        LocalProfile::attach(socket),
        directory.path().join("client"),
    );
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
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
            wake_probe_active: false,
            wake_verified_seq: 0,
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

    use morino_api::snapshots::{RegistrySnapshot, RegistryVersion};
    use morino_domain::workspace::{ProjectId, ProjectMetadata};
    use morino_protocol::Outcome;

    let initial = RegistrySnapshot {
        version: Some(RegistryVersion {
            generation: "gen-1".into(),
            revision: 1,
        }),
        ..Default::default()
    };
    let project_id = ProjectId::from_persisted_path(Path::new("/tmp/demo-repo")).unwrap();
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
    let peer = ScriptedControl::with_registry_at(service_wire, move |request| {
        if request.name.as_str() == OPERATION_REGISTRY_SNAPSHOT {
            let body = serde_json::to_value(served.lock().unwrap().clone()).unwrap();
            return Some(Outcome::Completed { body });
        }
        None
    });
    let service = peer.control.daemon_service_id().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let mut primary = BackendOwner::new(
        LocalProfile::attach(peer.socket.clone()),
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

    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let _guard = runtime.enter();
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        pool.poll(
            &mut primary,
            None,
            &ReconnectState::default(),
            Some(&service.backend),
            ClientActivityMode::ForegroundActive,
            &PlatformSyncPolicy::desktop(),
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

#[test]
fn startup_sync_catalog_failure_schedules_keepalive_reconnect() {
    let root = tempfile::tempdir().unwrap();
    let client_directory = root.path().join("client");
    let store = ProfileStore::new(client_directory.join("hosts")).unwrap();
    let id = ProfileId::parse("missing-host").unwrap();
    let backend = BackendId::parse("missing-backend").unwrap();
    let added = store
        .edit(
            0,
            ProfileEdit::Add {
                id: id.clone(),
                configuration: ProfileDraft {
                    label: "Missing".into(),
                    endpoint: ProfileEndpoint::Unix {
                        socket: root.path().join("does-not-exist.sock"),
                    },
                },
            },
        )
        .unwrap();
    store
        .validate_dial(added.get(&id).unwrap(), &backend)
        .unwrap();
    let mut primary = BackendOwner::new(
        LocalProfile::attach(root.path().join("primary.sock")),
        client_directory,
    );
    let mut pool = DaemonPool::default();
    pool.sync_catalog(&primary);
    settle_pool_until(&mut pool, &mut primary, |pool| pool.dials.is_empty());
    let sec = &pool.secondary[0];
    assert!(!sec.connected);
    assert!(sec.reconnect.next_at.is_some());
    assert!(!sec.reconnect.exhausted);
    assert_eq!(sec.reconnect.attempts, 1);
}

#[test]
fn secondary_keepalive_never_exhausts_and_explicit_disconnect_stops_it() {
    let root = tempfile::tempdir().unwrap();
    let client_directory = root.path().join("client");
    let store = ProfileStore::new(client_directory.join("hosts")).unwrap();
    let id = ProfileId::parse("offline-host").unwrap();
    let backend = BackendId::parse("offline-backend").unwrap();
    let added = store
        .edit(
            0,
            ProfileEdit::Add {
                id: id.clone(),
                configuration: ProfileDraft {
                    label: "Offline".into(),
                    endpoint: ProfileEndpoint::Unix {
                        socket: root.path().join("missing.sock"),
                    },
                },
            },
        )
        .unwrap();
    store
        .validate_dial(added.get(&id).unwrap(), &backend)
        .unwrap();
    let mut primary = BackendOwner::new(
        LocalProfile::attach(root.path().join("primary.sock")),
        client_directory,
    );
    let mut pool = DaemonPool::default();
    pool.sync_catalog(&primary);
    settle_pool_until(&mut pool, &mut primary, |pool| pool.dials.is_empty());
    for _ in 1..12 {
        pool.secondary[0].reconnect.next_at = Some(Instant::now());
        let mut model = Snapshot::connecting(1);
        pool.poll(
            &mut primary,
            None,
            &ReconnectState::default(),
            None,
            ClientActivityMode::ForegroundActive,
            &PlatformSyncPolicy::desktop(),
            &mut model,
            Waker::noop(),
        );
        settle_pool_until(&mut pool, &mut primary, |pool| pool.dials.is_empty());
    }
    assert!(!pool.secondary[0].reconnect.exhausted);
    assert!(pool.secondary[0].reconnect.next_at.is_some());
    assert_eq!(pool.secondary[0].reconnect.attempts, 12);

    pool.handle_command(Command::Disconnect { id }, &primary);
    assert!(pool.secondary[0].explicitly_disconnected);
    assert!(pool.secondary[0].reconnect.next_at.is_none());
}

#[test]
fn probe_offline_accelerates_verified_secondary_and_skips_explicit_disconnect() {
    let root = tempfile::tempdir().unwrap();
    let client_directory = root.path().join("client");
    let store = ProfileStore::new(client_directory.join("hosts")).unwrap();
    let auto_id = ProfileId::parse("auto-host").unwrap();
    let manual_id = ProfileId::parse("manual-host").unwrap();
    let auto_backend = BackendId::parse("auto-backend").unwrap();
    let manual_backend = BackendId::parse("manual-backend").unwrap();
    let added = store
        .edit(
            0,
            ProfileEdit::Add {
                id: auto_id.clone(),
                configuration: ProfileDraft {
                    label: "Auto".into(),
                    endpoint: ProfileEndpoint::Unix {
                        socket: root.path().join("auto.sock"),
                    },
                },
            },
        )
        .unwrap();
    store
        .validate_dial(added.get(&auto_id).unwrap(), &auto_backend)
        .unwrap();
    let cat = store.load().unwrap();
    let added2 = store
        .edit(
            cat.revision,
            ProfileEdit::Add {
                id: manual_id.clone(),
                configuration: ProfileDraft {
                    label: "Manual".into(),
                    endpoint: ProfileEndpoint::Unix {
                        socket: root.path().join("manual.sock"),
                    },
                },
            },
        )
        .unwrap();
    store
        .validate_dial(added2.get(&manual_id).unwrap(), &manual_backend)
        .unwrap();

    let mut primary = BackendOwner::new(
        LocalProfile::attach(root.path().join("primary.sock")),
        client_directory,
    );
    let mut pool = DaemonPool::default();
    pool.sync_catalog(&primary);
    settle_pool_until(&mut pool, &mut primary, |pool| pool.dials.is_empty());
    let future = Instant::now() + Duration::from_secs(30);
    pool.secondary[0].reconnect.next_at = Some(future);
    pool.secondary[1].disconnect(true);
    pool.handle_command(Command::ProbeOffline, &primary);
    let now = Instant::now();
    assert!(
        pool.secondary[0]
            .reconnect
            .next_at
            .is_some_and(|at| at <= now)
    );
    assert!(pool.secondary[1].reconnect.next_at.is_none());
}

#[test]
fn probe_backend_now_wakes_only_matching_offline_verified_secondary() {
    let root = tempfile::tempdir().unwrap();
    let client_directory = root.path().join("client");
    let store = ProfileStore::new(client_directory.join("hosts")).unwrap();
    let id = ProfileId::parse("remote-host").unwrap();
    let backend = BackendId::parse("remote-backend").unwrap();
    let other_backend = BackendId::parse("other-backend").unwrap();
    let added = store
        .edit(
            0,
            ProfileEdit::Add {
                id: id.clone(),
                configuration: ProfileDraft {
                    label: "Remote".into(),
                    endpoint: ProfileEndpoint::Unix {
                        socket: root.path().join("remote.sock"),
                    },
                },
            },
        )
        .unwrap();
    store
        .validate_dial(added.get(&id).unwrap(), &backend)
        .unwrap();
    let mut primary = BackendOwner::new(
        LocalProfile::attach(root.path().join("primary.sock")),
        client_directory,
    );
    let mut pool = DaemonPool::default();
    pool.sync_catalog(&primary);
    settle_pool_until(&mut pool, &mut primary, |pool| pool.dials.is_empty());

    let future = Instant::now() + Duration::from_secs(30);
    pool.secondary[0].reconnect.next_at = Some(future);
    pool.probe_backend_now(&other_backend);
    assert_eq!(pool.secondary[0].reconnect.next_at, Some(future));

    pool.probe_backend_now(&backend);
    let now = Instant::now();
    assert!(
        pool.secondary[0]
            .reconnect
            .next_at
            .is_some_and(|at| at <= now)
    );
}

#[test]
fn observation_lost_schedules_keepalive_retry_and_preserves_hints() {
    let mut worker = crate::runtime::tests::worker();
    let workspace = WorkspaceKey {
        backend: BackendId::parse("remote-b").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let hint = SessionKey {
        workspace: workspace.clone(),
        session: SessionId::new("sess-1"),
    };
    worker.model.selected = Some(workspace);
    worker.retained_hints = vec![hint.clone()];
    worker.observation_lost("observation stream interrupted".into());
    assert_eq!(worker.model.status, Status::ObservationUnavailable);
    assert!(worker.observation_retry.next_at.is_some());
    assert!(!worker.observation_retry.exhausted);
    assert_eq!(worker.retained_hints, vec![hint]);
}

#[test]
fn visible_unfocused_tracks_away_and_mobile_park_resumes_secondary_without_observation_retry() {
    let root = tempfile::tempdir().unwrap();
    let client_directory = root.path().join("client");
    let store = ProfileStore::new(client_directory.join("hosts")).unwrap();
    let id = ProfileId::parse("mobile-remote").unwrap();
    let backend = BackendId::parse("mobile-backend").unwrap();
    let added = store
        .edit(
            0,
            ProfileEdit::Add {
                id: id.clone(),
                configuration: ProfileDraft {
                    label: "Mobile Remote".into(),
                    endpoint: ProfileEndpoint::Unix {
                        socket: root.path().join("missing-mobile.sock"),
                    },
                },
            },
        )
        .unwrap();
    store
        .validate_dial(added.get(&id).unwrap(), &backend)
        .unwrap();

    let mut worker = crate::runtime::tests::worker();
    worker.backend = BackendOwner::new(
        LocalProfile::attach(root.path().join("primary.sock")),
        client_directory,
    );
    worker.daemons.sync_catalog(&worker.backend);
    settle_pool_until(&mut worker.daemons, &mut worker.backend, |pool| {
        pool.dials.is_empty()
    });
    worker.model.selected = Some(WorkspaceKey {
        backend,
        workspace: WorkspaceId::new(),
    });

    // Desktop unfocused must record away_since so prolonged refocus can revalidate.
    worker.handle_platform_signal(PlatformSignal::Activity(
        ClientActivityMode::VisibleUnfocused,
    ));
    assert!(worker.away_since.is_some());
    assert_eq!(
        worker.last_ui_activity,
        ClientActivityMode::VisibleUnfocused
    );

    // Dark-wake preserves last non-suspended UI activity mode.
    worker.handle_platform_signal(PlatformSignal::PowerSleeping);
    assert_eq!(worker.activity, ClientActivityMode::SystemSuspended);
    worker.handle_platform_signal(PlatformSignal::PowerWoke {
        sleep_duration: Some(Duration::from_secs(5)),
    });
    assert_eq!(worker.activity, ClientActivityMode::VisibleUnfocused);

    // Mobile graceful park suspends reconnect, marks ObservationUnavailable,
    // and resumes secondary via unpark_all_secondary without arming observation_retry.
    worker.policy = PlatformSyncPolicy::mobile();
    worker.handle_platform_signal(PlatformSignal::Activity(ClientActivityMode::Background));
    assert!(matches!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Grace { .. }
    ));
    worker.enter_graceful_park();
    assert_eq!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Parked
    );
    assert_eq!(worker.model.status, Status::ObservationUnavailable);
    assert!(!worker.model.connected);
    assert!(worker.reconnect.suspended);
    assert!(worker.observation_retry.suspended);

    worker.handle_platform_signal(PlatformSignal::Activity(
        ClientActivityMode::ForegroundActive,
    ));
    assert_eq!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Foreground
    );
    assert!(worker.observation_retry.next_at.is_none());
    assert_eq!(
        worker.last_ui_activity,
        ClientActivityMode::ForegroundActive
    );
}

#[test]
fn background_grace_clock_rejects_duplicates_stale_expiry_and_background_wakes() {
    let clock = std::sync::Arc::new(crate::runtime::tests::FakeClock::new(100, 100));
    let mut worker = crate::runtime::tests::worker_with_clock(clock.clone());
    worker.policy = PlatformSyncPolicy::ios();
    worker.model.connected = true;

    // Entering background arms one 25s continuous-clock grace deadline.
    worker.handle_platform_signal(PlatformSignal::Activity(ClientActivityMode::Background));
    assert!(worker.background_readonly);
    let (first_gen, first_deadline) = match worker.background_state {
        crate::runtime::BackgroundLifecycle::Grace {
            generation,
            deadline,
        } => (generation, deadline),
        other => panic!("expected Grace, got {other:?}"),
    };
    assert_eq!(
        first_deadline.remaining_at(crate::runtime::RuntimeClock::sample(clock.as_ref())),
        Duration::from_secs(25)
    );

    // Duplicate Background signal after 10s must not extend or reset the deadline.
    clock.advance(Duration::from_secs(10), Duration::from_secs(10));
    worker.handle_platform_signal(PlatformSignal::Activity(ClientActivityMode::Background));
    assert_eq!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Grace {
            generation: first_gen,
            deadline: first_deadline,
        }
    );

    // Network change and dark wake during grace must not clear or extend deadline.
    worker.handle_platform_signal(PlatformSignal::Network(
        morino_ui_core::runtime::activity::NetworkChange {
            generation: 1,
            kind: morino_ui_core::runtime::activity::NetworkKind::Cellular,
            interface_changed: true,
        },
    ));
    worker.handle_platform_signal(PlatformSignal::PowerWoke {
        sleep_duration: Some(Duration::from_secs(2)),
    });
    assert_eq!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Grace {
            generation: first_gen,
            deadline: first_deadline,
        }
    );

    // Returning to foreground before expiry cancels grace without disconnecting.
    worker.handle_platform_signal(PlatformSignal::Activity(
        ClientActivityMode::ForegroundActive,
    ));
    assert_eq!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Foreground
    );
    assert!(!worker.background_readonly);
    assert!(worker.model.connected);

    // Re-enter background -> stale expiration from first_gen must not park second_gen.
    worker.handle_platform_signal(PlatformSignal::Activity(ClientActivityMode::Background));
    let second_gen = match worker.background_state {
        crate::runtime::BackgroundLifecycle::Grace { generation, .. } => generation,
        other => panic!("expected second Grace, got {other:?}"),
    };
    assert_ne!(first_gen, second_gen);
    worker.handle_platform_signal(PlatformSignal::BackgroundTaskExpiring {
        generation: first_gen,
    });
    assert!(matches!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Grace { generation, .. } if generation == second_gen
    ));

    // Continuous clock passing deadline (even while awake clock pauses) parks once.
    clock.advance(Duration::from_secs(1), Duration::from_secs(25));
    worker.handle_platform_signal(PlatformSignal::Network(
        morino_ui_core::runtime::activity::NetworkChange {
            generation: 2,
            kind: morino_ui_core::runtime::activity::NetworkKind::Wifi,
            interface_changed: true,
        },
    ));
    assert_eq!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Parked
    );
    assert!(!worker.background_readonly);
    assert!(!worker.model.connected);
    assert!(worker.reconnect.suspended);

    // Network/dark-wake/protected-data while parked must never unpark or clear suspension.
    worker.handle_platform_signal(PlatformSignal::Network(
        morino_ui_core::runtime::activity::NetworkChange {
            generation: 3,
            kind: morino_ui_core::runtime::activity::NetworkKind::Wifi,
            interface_changed: true,
        },
    ));
    worker.handle_platform_signal(PlatformSignal::PowerWoke {
        sleep_duration: Some(Duration::from_secs(5)),
    });
    worker.handle_platform_signal(PlatformSignal::ProtectedDataAvailable);
    assert_eq!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Parked
    );
    assert!(worker.reconnect.suspended);
    assert!(worker.observation_retry.suspended);

    // Returning to foreground unparks cleanly.
    worker.handle_platform_signal(PlatformSignal::Activity(
        ClientActivityMode::ForegroundActive,
    ));
    assert_eq!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Foreground
    );
    assert!(!worker.reconnect.suspended);
    assert!(!worker.observation_retry.suspended);
}

#[test]
fn matching_background_task_expiring_parks_grace_idempotently() {
    let clock = std::sync::Arc::new(crate::runtime::tests::FakeClock::new(0, 0));
    let mut worker = crate::runtime::tests::worker_with_clock(clock);
    worker.policy = PlatformSyncPolicy::ios();
    worker.model.connected = true;

    worker.handle_platform_signal(PlatformSignal::Activity(ClientActivityMode::Background));
    let generation = match worker.background_state {
        crate::runtime::BackgroundLifecycle::Grace { generation, .. } => generation,
        other => panic!("expected Grace, got {other:?}"),
    };
    worker.handle_platform_signal(PlatformSignal::BackgroundTaskExpiring { generation });
    assert_eq!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Parked
    );
    let rev = worker.model.status.clone();
    // Second park call is a no-op.
    worker.enter_graceful_park();
    assert_eq!(
        worker.background_state,
        crate::runtime::BackgroundLifecycle::Parked
    );
    assert_eq!(worker.model.status, rev);
}

#[test]
fn reconnect_with_active_secondary_advances_model_request_and_keeps_publishing() {
    let root = tempfile::tempdir().unwrap();
    let client_directory = root.path().join("client");
    let primary_service = WireServiceId {
        backend: WireBackendId {
            value: "primary-backend".into(),
        },
        epoch: 1,
    };
    let secondary_service = WireServiceId {
        backend: WireBackendId {
            value: "secondary-backend".into(),
        },
        epoch: 2,
    };
    let (_primary_dir, primary_socket, primary_server) =
        crate::ipc::fixtures::scripted_registry_daemon(primary_service, || {});
    let (_secondary_dir, secondary_socket, secondary_server) =
        crate::ipc::fixtures::scripted_registry_daemon(secondary_service, || {});
    let connection = Connection::start_isolated(primary_socket, client_directory).unwrap();
    let timeout = Duration::from_secs(10);
    wait_snapshot(&connection, |model| model.connected);

    let catalog = connection
        .load_daemon_profiles()
        .unwrap()
        .recv_timeout(timeout)
        .unwrap()
        .unwrap();
    let draft = ProfileDraft::from_url(
        "Secondary",
        &format!("unix://{}", secondary_socket.display()),
    )
    .unwrap();
    let added = connection
        .edit_daemon_profiles(catalog.revision, ProfileChange::Add(draft))
        .unwrap()
        .recv_timeout(timeout)
        .unwrap()
        .unwrap();
    let id = added.profiles[0].id.clone();
    connection
        .connect_daemon(id.clone())
        .unwrap()
        .recv_timeout(timeout)
        .unwrap()
        .unwrap();
    wait_snapshot(&connection, |model| {
        model
            .daemons
            .iter()
            .any(|row| row.id.as_ref() == Some(&id) && row.connected)
    });

    // Select a workspace owned by the secondary daemon so `selected_is_secondary()` is true.
    let sec_key = WorkspaceKey {
        backend: BackendId::parse("secondary-backend").unwrap(),
        workspace: WorkspaceId::new(),
    };
    let select_req = connection
        .select_with_hints(sec_key.clone(), Vec::new())
        .unwrap();
    wait_snapshot(&connection, |model| {
        model.request == select_req && model.selected.as_ref() == Some(&sec_key)
    });

    // Triggering reconnect must advance `model.request` instead of leaving `Worker::publish()` frozen.
    let reconnect_req = connection.reconnect().unwrap();
    assert!(reconnect_req > select_req);
    assert!(connection.revalidate_now());
    let published = wait_snapshot(&connection, |model| model.request == reconnect_req);
    assert_eq!(published.selected.as_ref(), Some(&sec_key));
    connection.stop();
    let _ = primary_server.join();
    let _ = secondary_server.join();
}

#[test]
fn pool_poll_detects_primary_closed_without_suspect_heartbeat() {
    let root = tempfile::tempdir().unwrap();
    let client_directory = root.path().join("client");
    let primary_service = WireServiceId {
        backend: WireBackendId {
            value: "primary-closed".into(),
        },
        epoch: 1,
    };
    let (_primary_dir, primary_socket, primary_server) =
        crate::ipc::fixtures::scripted_registry_daemon(primary_service, || {});
    let mut primary = BackendOwner::new(LocalProfile::attach(primary_socket), client_directory);
    let service = primary.connect_link().ok().expect("connect_link succeeded");
    let registry = primary
        .read_initial_registry(&service)
        .ok()
        .expect("read_initial_registry succeeded");

    let mut pool = DaemonPool::default();
    pool.set_primary_connected(service, &registry, Some("host".into()));

    // Simulate an unexpected transport close while link_health is Closed (not Suspect).
    primary.disconnect();
    let mut model = Snapshot::connecting(1);
    let report = pool.poll(
        &mut primary,
        Some(LinkHealthSnapshot {
            health: LinkHealth::Closed,
            consecutive_misses: 0,
            last_round_trip: None,
            wake_probe_active: false,
            wake_verified_seq: 0,
        }),
        &ReconnectState::default(),
        None,
        ClientActivityMode::ForegroundActive,
        &PlatformSyncPolicy::desktop(),
        &mut model,
        Waker::noop(),
    );
    assert!(
        report.primary_dead_link.is_some(),
        "pool.poll must report primary_dead_link when primary control closes even without Suspect heartbeat"
    );

    let _ = primary_server.join();
}

#[test]
fn overlapping_network_and_duplicate_activity_signals_deduplicate_cleanly() {
    use crate::runtime::RuntimeClock as _;
    use morino_ui_core::runtime::activity::{NetworkChange, NetworkKind};

    let clock = std::sync::Arc::new(crate::runtime::tests::FakeClock::new(200, 200));
    let mut worker = crate::runtime::tests::worker_with_clock(clock.clone());
    worker.policy = PlatformSyncPolicy::android();
    worker.model.connected = true;

    // First Wifi change records timestamp and triggers revalidate.
    let t0 = clock.instant();
    worker.handle_platform_signal(PlatformSignal::Network(NetworkChange {
        generation: 1,
        kind: NetworkKind::Wifi,
        interface_changed: true,
    }));
    assert_eq!(worker.last_network, Some((NetworkKind::Wifi, t0)));

    // Overlapping Wifi signal 50ms later is suppressed without bumping timestamp.
    clock.advance(Duration::from_millis(50), Duration::from_millis(50));
    worker.handle_platform_signal(PlatformSignal::Network(NetworkChange {
        generation: 2,
        kind: NetworkKind::Wifi,
        interface_changed: true,
    }));
    assert_eq!(worker.last_network, Some((NetworkKind::Wifi, t0)));

    // Rapid interface flip Wifi -> Cellular within 250ms is accepted immediately.
    clock.advance(Duration::from_millis(50), Duration::from_millis(50));
    let t_cell = clock.instant();
    worker.handle_platform_signal(PlatformSignal::Network(NetworkChange {
        generation: 3,
        kind: NetworkKind::Cellular,
        interface_changed: true,
    }));
    assert_eq!(worker.last_network, Some((NetworkKind::Cellular, t_cell)));

    // Same kind after >= 250ms is accepted again.
    clock.advance(Duration::from_millis(300), Duration::from_millis(300));
    let t_later = clock.instant();
    worker.handle_platform_signal(PlatformSignal::Network(NetworkChange {
        generation: 4,
        kind: NetworkKind::Cellular,
        interface_changed: true,
    }));
    assert_eq!(worker.last_network, Some((NetworkKind::Cellular, t_later)));

    // Offline suspends reconnect and MemoryWarning does not panic or disconnect.
    worker.handle_platform_signal(PlatformSignal::Network(NetworkChange {
        generation: 5,
        kind: NetworkKind::Offline,
        interface_changed: true,
    }));
    assert!(worker.reconnect.suspended);
    worker.handle_platform_signal(PlatformSignal::MemoryWarning);
    assert!(worker.model.connected);

    // Duplicate Background activity does not extend grace; unlock stays safe.
    worker.handle_platform_signal(PlatformSignal::Activity(ClientActivityMode::Background));
    let first_state = worker.background_state;
    clock.advance(Duration::from_secs(5), Duration::from_secs(5));
    worker.handle_platform_signal(PlatformSignal::Activity(ClientActivityMode::Background));
    assert_eq!(worker.background_state, first_state);
    worker.handle_platform_signal(PlatformSignal::ProtectedDataAvailable);
    assert_eq!(worker.activity, ClientActivityMode::Background);
}
