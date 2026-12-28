//! Authenticated handshake and heartbeat ownership against a real daemon.
#![cfg(unix)]

use std::{
    thread,
    time::{Duration, Instant},
};

use morino_client::{LinkHealth, RemoteClient, hello_for_socket};
use morino_service_tests::process::SpawnedDaemon;

#[test]
fn a_real_daemon_echoes_the_probe_and_monitor_does_not_keep_its_owner_alive() {
    let program = std::env::var_os("MORINO_TEST_DAEMON")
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
        RemoteClient::connect(morino_transport::connect_unix(&socket).unwrap(), &hello).unwrap();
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

#[test]
fn schema_30_handshake_reports_host_info_and_live_device_routes_broadcast_on_change() {
    use morino_client::{
        ClientControl,
        service_tests::{PairInput, pair_with_host},
    };
    use morino_wire::{
        WIRE_SCHEMA_VERSION,
        pairing::{
            OPERATION_DEVICE_ROUTES_OBSERVE, OPERATION_TRANSPORT_DIRECT_SET,
            WireDeviceRoutesObserve, WireTransportDirectSet,
        },
    };

    let program = std::env::var_os("MORINO_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("route-bcast-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = directory.path().join("d.sock");
    let _daemon = SpawnedDaemon::start(
        program,
        &socket,
        directory.path().join("data"),
        None,
        "route-bcast-tests",
        "test",
    )
    .unwrap();

    // Local Unix control lane sees ServerIdentity.app_version and WireBootstrap.host_info.
    let host_control = ClientControl::connect_socket(&socket, "route-bcast-host", "test").unwrap();
    let service = host_control.daemon_service_id().unwrap();
    let app_version = host_control
        .client()
        .server()
        .app_version
        .clone()
        .expect("server must advertise app_version in Ready");
    assert!(!app_version.trim().is_empty());
    let bootstrap = host_control.bootstrap();
    assert_eq!(bootstrap.host_info.app_version, app_version);

    // Pair a simulated remote client over direct loopback TLS.
    let pairing = host_control.pairing_begin(&service).unwrap();
    let client_dir = directory.path().join("client");
    let creds_dir = client_dir.join("paired-credentials");
    std::fs::create_dir_all(&creds_dir).unwrap();
    let pair_input = PairInput {
        endpoints: vec!["127.0.0.1".into()],
        port: pairing.port,
        pin: pairing.pin.clone(),
        code: Some(pairing.code.clone()),
        token: None,
        device_name: "Broadcast Probe".into(),
        user_override: None,
    };
    let pair_creds = creds_dir.clone();
    let pair_thread = thread::spawn(move || pair_with_host(pair_input, &pair_creds));
    let deadline = Instant::now() + Duration::from_secs(10);
    let request_id = loop {
        let status = host_control.pairing_status(&service).unwrap();
        if let Some(pending) = status
            .pending
            .iter()
            .find(|p| p.device_name == "Broadcast Probe")
        {
            break pending.request_id.clone();
        }
        assert!(Instant::now() < deadline, "pairing request timed out");
        thread::sleep(Duration::from_millis(25));
    };
    host_control
        .pairing_decide(&service, request_id, true)
        .unwrap();
    let completed = pair_thread.join().unwrap().unwrap();
    let remote = morino_client::service_tests::connect_paired_control(
        &client_dir,
        &creds_dir,
        completed.draft,
        completed.expected_backend,
    )
    .unwrap();
    let remote_service = remote.daemon_service_id().unwrap();
    let initial_rev = remote.bootstrap().route_revision;
    assert!(initial_rev >= 1);

    // Subscribe to host.device_routes_observe and consume initial snapshot.
    let sub = morino_ui_core::ipc::subscription::BoundSubscription::reserve(
        remote.client().requests().clone(),
    );
    let sub_id = sub.id();
    let ack: u64 = remote
        .client()
        .call(
            OPERATION_DEVICE_ROUTES_OBSERVE,
            serde_json::to_value(WireDeviceRoutesObserve {
                schema: WIRE_SCHEMA_VERSION,
                service: (&remote_service).into(),
                subscription: sub_id,
            })
            .unwrap(),
        )
        .unwrap();
    assert_eq!(ack, sub_id);

    let wait_bundle = |min_rev: u64| -> morino_wire::pairing::WireDeviceRouteBundle {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            while let Some(frame) = sub.queue().pop() {
                if let morino_ui_core::ipc::inbound::SubscriptionFrame::Event(event) = frame
                    && let morino_wire::lifecycle::WireSubscriptionEventBody::DeviceRoutesChanged {
                        bundle,
                    } = event.event
                    && bundle.route_revision >= min_rev
                {
                    return *bundle;
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for route_revision >= {min_rev}"
            );
            thread::sleep(Duration::from_millis(15));
        }
    };
    let first = wait_bundle(initial_rev);
    assert_eq!(first.route_revision, initial_rev);

    // Mutate direct advertise_hosts on daemon -> expect zero-poll live push.
    let _updated: morino_wire::pairing::WireHostTransportsSnapshot = host_control
        .client()
        .call(
            OPERATION_TRANSPORT_DIRECT_SET,
            serde_json::to_value(WireTransportDirectSet {
                schema: WIRE_SCHEMA_VERSION,
                service: (&service).into(),
                enabled: Some(true),
                advertise_hosts: Some(vec!["192.168.10.20".into()]),
            })
            .unwrap(),
        )
        .unwrap();
    let pushed = wait_bundle(initial_rev + 1);
    assert!(pushed.route_revision > initial_rev);
    assert!(
        pushed
            .direct
            .as_ref()
            .is_some_and(|d| d.endpoints.iter().any(|ep| ep == "192.168.10.20")),
        "broadcast must carry updated advertised endpoint: {pushed:?}"
    );
}
