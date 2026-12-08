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
    let output_scopes = Arc::new(LeaseScopes::default());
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
