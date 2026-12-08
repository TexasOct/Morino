//! Profile connection custody through the public daemon catalog.
use octarium_api::identity::BackendId;
use octarium_client::LocalDaemon;
use octarium_client::daemon::{
    ProfileConnections, ProfileDraft, ProfileEdit, ProfileEndpoint, ProfileId, ProfileStore,
};
use octarium_client::service_tests::scripted_registry_daemon;
use octarium_service_tests::process::SpawnedDaemon;
use octarium_wire::ids::{WireBackendId, WireServiceId};

fn id(value: &str) -> ProfileId {
    ProfileId::parse(value).unwrap()
}

fn local(label: &str, socket: &str) -> ProfileDraft {
    ProfileDraft {
        label: label.into(),
        endpoint: ProfileEndpoint::Unix {
            socket: socket.into(),
        },
    }
}

fn store() -> (tempfile::TempDir, ProfileStore) {
    let root = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(root.path().join("client")).unwrap();
    (root, store)
}

#[test]
fn profile_connect_allows_an_unrelated_edit_during_first_trust() {
    use octarium_wire::ids::{WireBackendId, WireServiceId};

    let (root, store) = store();
    let profile = id("secondary");
    let backend = BackendId::parse("secondary-backend").unwrap();
    let (socket_dir, socket, server) = scripted_registry_daemon(
        WireServiceId {
            backend: WireBackendId {
                value: backend.as_str().into(),
            },
            epoch: 7,
        },
        {
            let store = store.clone();
            let other_socket = root.path().join("other.sock");
            move || {
                let catalog = store.load().unwrap();
                store
                    .edit(
                        catalog.revision,
                        ProfileEdit::Add {
                            id: id("other"),
                            configuration: local("Other", other_socket.to_str().unwrap()),
                        },
                    )
                    .unwrap();
            }
        },
    );
    store
        .edit(
            0,
            ProfileEdit::Add {
                id: profile.clone(),
                configuration: local("Secondary", socket.to_str().unwrap()),
            },
        )
        .unwrap();
    let mut connections = ProfileConnections::new(store.clone());
    connections.connect(&profile).unwrap();
    assert_eq!(
        connections
            .control(&profile)
            .unwrap()
            .daemon_service_id()
            .unwrap()
            .backend,
        backend
    );
    let saved = store.load().unwrap();
    assert_eq!(saved.get(&profile).unwrap().expected_backend, Some(backend));
    assert!(saved.get(&id("other")).is_some());
    connections.disconnect(&profile);
    server.join().unwrap();
    drop(socket_dir);
}

#[test]
fn two_local_registrations_connect_disconnect_and_remove_independently() {
    struct DaemonGuard(Option<LocalDaemon>);
    impl Drop for DaemonGuard {
        fn drop(&mut self) {
            if let Some(daemon) = self.0.take() {
                daemon.shutdown();
            }
        }
    }
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let root = tempfile::Builder::new()
        .prefix("profiles-")
        .tempdir_in("/tmp")
        .unwrap();
    let a_socket = root.path().join("a.sock");
    let b_socket = root.path().join("b.sock");
    let mut a = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program.clone(),
            &a_socket,
            root.path().join("data-a"),
            None,
            "profiles-test",
            "test",
        )
        .unwrap(),
    );
    let _b = SpawnedDaemon::from_local(
        LocalDaemon::start(
            program,
            &b_socket,
            root.path().join("data-b"),
            None,
            "profiles-test",
            "test",
        )
        .unwrap(),
    );
    let store = ProfileStore::new(root.path().join("client")).unwrap();
    let first = store
        .edit(
            0,
            ProfileEdit::Add {
                id: id("a"),
                configuration: local("A", a_socket.to_str().unwrap()),
            },
        )
        .unwrap();
    store
        .edit(
            first.revision,
            ProfileEdit::Add {
                id: id("b"),
                configuration: local("B", b_socket.to_str().unwrap()),
            },
        )
        .unwrap();
    assert!(
        store.local_profile(&id("a")).is_err(),
        "unverified registration cannot launch the desktop"
    );
    let mut flow = ProfileConnections::new(store.clone());
    flow.connect(&id("a")).unwrap();
    flow.connect(&id("b")).unwrap();
    let original_a = flow.control(&id("a")).unwrap();
    let original_b = flow.control(&id("b")).unwrap();
    let a_service = original_a.daemon_service_id().unwrap();
    let b_service = original_b.daemon_service_id().unwrap();
    assert_ne!(a_service.backend, b_service.backend);
    let resolved = store.local_profile(&id("a")).unwrap();
    assert!(resolved.launch().is_none());
    assert_eq!(
        resolved.expected_backend(),
        Some(a_service.backend.as_str())
    );
    flow.disconnect(&id("a"));
    assert!(flow.control(&id("a")).is_err());
    original_a.registry_snapshot().unwrap();
    flow.control(&id("b")).unwrap().registry_snapshot().unwrap();
    flow.connect(&id("a")).unwrap();
    let catalog = store.load().unwrap();
    flow.edit(catalog.revision, ProfileEdit::Remove { id: id("a") })
        .unwrap();
    assert!(flow.control(&id("a")).is_err());
    original_a.registry_snapshot().unwrap();
    flow.control(&id("b")).unwrap().registry_snapshot().unwrap();
    a.shutdown();
    assert_eq!(
        flow.control(&id("b")).unwrap().daemon_service_id().unwrap(),
        b_service
    );
    let saved = store.load().unwrap();
    assert_eq!(saved.profiles.len(), 1);
    assert_eq!(
        saved.profiles[0].expected_backend.as_ref(),
        Some(&b_service.backend)
    );
}
