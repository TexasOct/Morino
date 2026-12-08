//! Authenticated handshake and heartbeat ownership against a real daemon.
#![cfg(unix)]

use std::{
    thread,
    time::{Duration, Instant},
};

use octarium_client::{LinkHealth, RemoteClient, hello_for_socket};
use octarium_service_tests::process::SpawnedDaemon;

#[test]
fn a_real_daemon_echoes_the_probe_and_monitor_does_not_keep_its_owner_alive() {
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("heartbeat-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = directory.path().join("d.sock");
    let _daemon = SpawnedDaemon::start(
        program,
        &socket,
        directory.path().join("data"),
        None,
        "heartbeat-tests",
        "test",
    )
    .unwrap();
    let hello = hello_for_socket(&socket, "heartbeat-tests", "test").unwrap();
    let (client, _) =
        RemoteClient::connect(octarium_transport::connect_unix(&socket).unwrap(), &hello).unwrap();
    let admitted = Instant::now();
    let deadline = admitted + Duration::from_secs(36);
    loop {
        if client.link_health().last_round_trip.is_some() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "authenticated daemon Pong deadline"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(client.link_health().health, LinkHealth::Responsive);
    let weak = client.outbound_weak();
    drop(client);
    let deadline = Instant::now() + Duration::from_secs(5);
    while weak.strong_count() != 0 {
        assert!(
            Instant::now() < deadline,
            "heartbeat must not own the lane indefinitely"
        );
        thread::sleep(Duration::from_millis(10));
    }
}
