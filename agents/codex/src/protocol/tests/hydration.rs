use super::*;

#[test]
fn recorded_output_only_result_has_explicit_completion_without_a_call_join() {
    let mut p = projection();
    p.hydrate_terminal_turn(&json!({"id":"saved","status":"completed"}))
        .unwrap();
    p.hydrate_record(&json!({"turnId":"saved","completedAtMs":1,"item":{"id":"result","type":"functionCallOutput","name":"tool","output":"returned body"}})).unwrap();
    let history = p.history(None).unwrap();
    assert_eq!(history.entries.len(), 1);
    let SessionEntryKind::Message(message) = &history.entries[0].kind else {
        panic!("expected a result message");
    };
    assert_eq!(message.state, Some(morino_domain::ActivityState::Succeeded));
    assert!(message.tool_call_id.is_none());
    assert_eq!(message.plain_text(), "returned body");
}

#[test]
fn terminal_turn_does_not_certify_unfinished_tool_results() {
    let mut p = projection();
    p.hydrate_terminal_turn(&json!({"id":"saved","status":"interrupted"}))
        .unwrap();
    for status in ["inProgress", "futureStatus"] {
        let item = json!({"id":"tool","type":"commandExecution","command":"work","status":status});
        assert!(
            p.hydrate_record(&json!({"turnId":"saved","item":item}))
                .is_err(),
            "turn settlement cannot complete a tool: {status}"
        );
        assert!(p.history(None).unwrap().entries.is_empty());
    }
}

#[test]
fn live_completion_cannot_certify_a_nonterminal_or_malformed_tool_status() {
    for status in [json!("inProgress"), json!("futureStatus"), Value::Null] {
        let mut p = projection();
        let start = json!({"threadId":"thread","turnId":"turn","item":{"id":"tool","type":"commandExecution","command":"fixture","status":"inProgress"}});
        p.notification("item/started", &start).unwrap();
        let mut completion = start;
        completion["item"]["status"] = status;
        assert!(p.notification("item/completed", &completion).is_err());
        assert!(p.history(None).unwrap().entries.is_empty());
        assert!(
            p.items.contains_key(&("turn".into(), "tool".into())),
            "refusal must preserve the partial evidence"
        );
    }
    let mut p = projection();
    p.hydrate_terminal_turn(&json!({"id":"turn","status":"completed"}))
        .unwrap();
    assert!(p.hydrate_record(&json!({"turnId":"turn","item":{"id":"answer","type":"agentMessage","text":"partial","status":null}})).is_err());
}

#[test]
fn items_without_native_terminal_status_need_recorded_completion_evidence() {
    let mut p = projection();
    p.hydrate_terminal_turn(&json!({"id":"saved","status":"interrupted"}))
        .unwrap();
    for item in [
        json!({"id":"search","type":"webSearch","query":"fixture"}),
        json!({"id":"partial","type":"agentMessage","text":"unfinished"}),
    ] {
        assert!(
            p.hydrate_record(&json!({"turnId":"saved","item":item}))
                .is_err()
        );
        assert!(p.history(None).unwrap().entries.is_empty());
    }
    p.hydrate_record(&json!({"turnId":"saved","item":{"id":"answer","type":"agentMessage","text":"recorded completion"},"completedAtMs":1})).unwrap();
    assert_eq!(p.history(None).unwrap().entries.len(), 1);
}

#[test]
fn buffered_historical_error_is_evidence_not_a_resurrected_retry() {
    let mut p = projection();
    p.hydrate_terminal_turn(&json!({"id":"saved","status":"failed"}))
        .unwrap();
    let events = p.notification("error", &json!({"threadId":"thread","turnId":"saved","error":{"message":"original failure"},"willRetry":true})).unwrap();
    assert!(
        matches!(events.as_slice(), [SessionEvent::Diagnostic { message, .. }] if message=="original failure")
    );
    assert!(p.turn.is_none());
    assert_eq!(p.selection.is_streaming, Some(false));
}

#[test]
fn malformed_known_controls_and_future_statuses_remain_evidence() {
    let mut p = projection();
    for (method, params) in [
        (
            "thread/status/changed",
            json!({"threadId":"thread","status":{"type":"futureStatus"}}),
        ),
        ("remoteControl/status/changed", json!({"status":"disabled"})),
        ("mcpServer/startupStatus/updated", Value::Null),
        (
            "thread/tokenUsage/updated",
            json!({"threadId":"thread","turnId":"turn","tokenUsage":{"last":{"inputTokens":-1}}}),
        ),
    ] {
        let events = p.notification(method, &params).unwrap();
        assert!(
            matches!(events.as_slice(), [SessionEvent::Unknown { raw, .. }] if raw==&params),
            "{method}: {events:?}"
        );
    }
    assert!(p.turn.is_none());
}

#[test]
fn interrupted_collaboration_is_not_a_successful_tool_result() {
    let item = json!({"id":"collab","type":"collabAgentToolCall","tool":"wait","status":"interrupted","agentsStates":{}});
    let mut p = projection();
    p.commit(&json!({"turnId":"turn","item":item})).unwrap();
    let history = p.history(None).unwrap();
    assert!(
        matches!(&history.entries[1].kind, SessionEntryKind::Message(message) if message.is_error)
    );
}
