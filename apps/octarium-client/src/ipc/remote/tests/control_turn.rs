use super::*;

#[test]
fn an_already_delivered_reply_is_not_lost_to_a_following_close() {
    struct CompleteThenClose {
        lane: Arc<ControlLane>,
    }
    impl Transport for CompleteThenClose {
        fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
            let (_, payload) =
                octarium_protocol::decode_payload(frame, &octarium_protocol::Limits::default())
                    .unwrap();
            let request: OperationRequest = deserialize(payload).unwrap();
            self.lane.inbox.deliver_result(OperationResult {
                id: request.id,
                outcome: Outcome::Completed {
                    body: serde_json::json!({ "settled": true }),
                },
            });
            self.lane.record_first_failure(Invalidation {
                reason: InvalidationReason::EndOfStream,
                error_code: None,
                detail: "EOF after delivered reply".into(),
            });
            Ok(())
        }
        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            unreachable!()
        }
    }
    let output_scopes = Arc::new(OutputScopes::default());
    let lane = control_lane(Box::new(CapturedFrames(Arc::default())), &output_scopes);
    let client = test_client_with_lane(
        CompleteThenClose { lane: lane.clone() },
        lane,
        output_scopes,
    );
    let reply = client
        .call_value(
            octarium_wire::catalog::OPERATION_QUERY,
            serde_json::json!({}),
        )
        .unwrap();
    assert_eq!(reply, serde_json::json!({ "settled": true }));
}

#[cfg(unix)]
#[test]
fn a_real_daemon_echoes_the_probe_and_monitor_does_not_keep_its_owner_alive() {
    struct DaemonGuard(Option<crate::LocalDaemon>);
    impl Drop for DaemonGuard {
        fn drop(&mut self) {
            if let Some(daemon) = self.0.take() {
                daemon.shutdown();
            }
        }
    }
    let program = std::env::var_os("OCTARIUM_TEST_DAEMON")
        .expect("run through scripts/test_client_daemon.py -- <test command>");
    let directory = tempfile::Builder::new()
        .prefix("heartbeat-")
        .tempdir_in("/tmp")
        .unwrap();
    let socket = directory.path().join("d.sock");
    let _daemon = DaemonGuard(Some(
        crate::LocalDaemon::start(
            program,
            &socket,
            directory.path().join("data"),
            None,
            "heartbeat-tests",
            "test",
        )
        .unwrap(),
    ));
    let hello = crate::ipc::hello_for_socket(&socket, "heartbeat-tests", "test").unwrap();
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
    let weak = Arc::downgrade(&client.outbound);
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
