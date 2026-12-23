use super::*;

fn observation(id: &str, active: bool) -> PiEvent {
    let raw = json!({"type":"extension_ui_request","method":"setStatus",
        "statusKey":"octarium-session-liveness",
        "statusText":json!({"kind":"octarium.session-liveness","version":1,
            "sessionId":id,"active":active,"subagentsRegistered":true}).to_string()});
    let DecodedRecord::Event(event) = octarium_pi::protocol::decode_record(raw) else {
        panic!("expected typed provider observation")
    };
    *event
}

#[test]
fn notices_need_a_close_decision_and_observations_belong_to_the_original_attachment() {
    let mut r = resource("parent");
    r.attach_runtime(1).unwrap();
    r.route_runtime_event((pi_event("parent", 1, PiEvent::AgentSettled)).into());
    assert_eq!(
        r.route_runtime_event((pi_event("parent", 1, observation("parent", true))).into()),
        RoutedEvent::Applied
    );
    assert!(!r.has_active_work(), "the parent can accept a new prompt");
    assert!(r.has_retained_work());
    assert_eq!(r.request_close(Instant::now()), CloseRequest::AwaitDecision);
    assert!(r.cancel_close());
    assert_eq!(
        r.route_runtime_event((pi_event("parent", 1, observation("foreign", false))).into()),
        RoutedEvent::Rejected(EventRejection::ForeignSession)
    );
    assert!(r.has_retained_work());
    r.note_exit(Some(0));
    assert!(r.conversation().session_liveness.is_none());
    assert!(!r.conversation().has_retained_extension_work());
    r.attach_runtime(2).unwrap();
    assert!(r.conversation().session_liveness.is_none());
    assert!(!r.has_observed_parent_settlement());
    assert_eq!(
        r.route_runtime_event((pi_event("parent", 1, observation("parent", true))).into()),
        RoutedEvent::Rejected(EventRejection::StaleGeneration)
    );
    assert!(r.conversation().session_liveness.is_none());
}
