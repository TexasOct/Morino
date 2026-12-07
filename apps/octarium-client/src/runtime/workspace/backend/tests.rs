use super::*;

mod managed;

struct DaemonGuard(Option<crate::LocalDaemon>);
impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(daemon) = self.0.take() {
            daemon.shutdown();
        }
    }
}

#[test]
fn backend_owner_replacement_and_failure_leave_another_backend_usable() {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("owners-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket_a = directory.path().join("a.sock");
    let socket_b = directory.path().join("b.sock");
    let mut daemon_a = DaemonGuard(Some(
        crate::LocalDaemon::start(
            program.clone(),
            &socket_a,
            directory.path().join("data-a"),
            None,
            "owner-test",
            "test",
        )
        .unwrap(),
    ));
    let _daemon_b = DaemonGuard(Some(
        crate::LocalDaemon::start(
            program,
            &socket_b,
            directory.path().join("data-b"),
            None,
            "owner-test",
            "test",
        )
        .unwrap(),
    ));
    let mut a = BackendOwner::new(
        crate::management::LocalProfile::attach(socket_a),
        directory.path().join("client"),
    );
    let mut b = BackendOwner::new(
        crate::management::LocalProfile::attach(socket_b),
        directory.path().join("client"),
    );
    let (_, service_a) = a
        .connect()
        .unwrap_or_else(|error| panic!("{}", error.detail));
    let (_, service_b) = b
        .connect()
        .unwrap_or_else(|error| panic!("{}", error.detail));
    assert_ne!(service_a.backend, service_b.backend);
    let original_a = a.control().unwrap().client().clone();
    a.disconnect();
    assert!(a.control().is_err());
    assert!(
        original_a.closed_reason().is_none(),
        "replacement never revokes an original receipt lane"
    );
    assert_eq!(b.control().unwrap().daemon_service_id().unwrap(), service_b);
    b.control().unwrap().registry_snapshot().unwrap();
    let (_, rebound) = a
        .connect()
        .unwrap_or_else(|error| panic!("{}", error.detail));
    assert_eq!(rebound, service_a);
    assert!(
        !Arc::ptr_eq(&original_a, a.control().unwrap().client()),
        "explicit reconnect acquires a new lane"
    );
    daemon_a.0.take().unwrap().shutdown();
    assert!(a.control().unwrap().registry_snapshot().is_err());
    assert!(
        a.connect().is_err(),
        "attach-only failure never starts a daemon"
    );
    assert!(
        a.control().is_err(),
        "a failed replacement installs no stale authority"
    );
    b.control().unwrap().registry_snapshot().unwrap();
    assert_eq!(b.control().unwrap().daemon_service_id().unwrap(), service_b);
}

#[test]
fn connect_link_validates_bootstrap_without_reading_workspace_registry() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let registry_calls = Arc::new(AtomicUsize::new(0));
    let seen_calls = registry_calls.clone();
    let expected_service = octarium_wire::ids::WireServiceId {
        backend: octarium_wire::ids::WireBackendId {
            value: "split-connect".into(),
        },
        epoch: 9,
    };
    let (socket_dir, socket, server) =
        crate::ipc::fixtures::scripted_registry_daemon(expected_service.clone(), move || {
            seen_calls.fetch_add(1, Ordering::SeqCst);
        });
    let mut owner = BackendOwner::new(
        crate::management::LocalProfile::attach(socket),
        socket_dir.path().join("client"),
    );
    let service = owner
        .connect_link()
        .unwrap_or_else(|error| panic!("{}", error.detail));
    assert_eq!(service, expected_service.to_api().unwrap());
    assert_eq!(
        registry_calls.load(Ordering::SeqCst),
        0,
        "connect_link validates handshake and bootstrap without reading workspace registry"
    );
    owner
        .read_initial_registry(&service)
        .unwrap_or_else(|error| panic!("{}", error.detail));
    assert_eq!(registry_calls.load(Ordering::SeqCst), 1);
    owner.disconnect();
    server.join().unwrap();
}
