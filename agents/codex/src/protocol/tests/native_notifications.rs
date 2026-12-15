use super::*;

fn item(id: &str, value: Value) -> Value {
    let mut value = value;
    value["id"] = json!(id);
    value
}
fn lifecycle(projection: &mut Projection, method: &str, value: Value) -> Vec<SessionEvent> {
    projection
        .notification(
            method,
            &json!({"threadId":"thread","turnId":"turn","item":value}),
        )
        .unwrap()
}
fn delta(projection: &mut Projection, method: &str, id: &str, fields: Value) -> Vec<SessionEvent> {
    let mut params = fields;
    params["threadId"] = json!("thread");
    params["turnId"] = json!("turn");
    params["itemId"] = json!(id);
    projection.notification(method, &params).unwrap()
}
fn no_unknown(events: &[SessionEvent]) {
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SessionEvent::Unknown { .. })),
        "known native notification became unknown: {events:?}"
    );
}

#[test]
fn original_start_snapshots_share_the_active_capacity_and_refusal_is_atomic() {
    let mut projection = projection();
    let native = item(
        "large",
        json!({"type":"commandExecution","command":"x".repeat(MAX_HISTORY / 2),"status":"inProgress"}),
    );
    assert!(
        projection
            .notification(
                "item/started",
                &json!({"threadId":"thread","turnId":"turn","item":native})
            )
            .is_err()
    );
    assert_eq!(projection.active_bytes, 0);
    assert!(projection.items.is_empty());
    assert!(projection.item_starts.is_empty());
    let native = item(
        "small",
        json!({"type":"commandExecution","command":"pwd","status":"inProgress"}),
    );
    lifecycle(&mut projection, "item/started", native.clone());
    let bytes = serde_json::to_vec(&native).unwrap().len() * 2;
    assert_eq!(projection.active_bytes, bytes);
    assert!(lifecycle(&mut projection, "item/started", native).is_empty());
    assert_eq!(projection.active_bytes, bytes);
    assert_eq!(projection.item_starts.len(), 1);
}

#[test]
fn native_thread_and_status_notifications_never_become_transcript_rows() {
    let mut projection = projection();
    for (method, params) in [
        (
            "thread/started",
            json!({"thread":{"id":"thread","status":{"type":"idle"}}}),
        ),
        (
            "thread/status/changed",
            json!({"threadId":"thread","status":{"type":"active","activeFlags":[]}}),
        ),
        (
            "remoteControl/status/changed",
            json!({"installationId":"installation","serverName":"fixture","status":"disabled","environmentId":null}),
        ),
        ("account/rateLimits/updated", json!({"rateLimits":{}})),
        (
            "mcpServer/startupStatus/updated",
            json!({"name":"fixture","status":"ready"}),
        ),
    ] {
        let events = projection.notification(method, &params).unwrap();
        assert!(
            events.is_empty(),
            "control notification must not create transcript activity: {method}: {events:?}"
        );
    }
    assert!(
        projection.turn.is_none(),
        "status alone cannot start a turn"
    );
    assert!(
        projection
            .notification("thread/started", &json!({"thread":{"id":"foreign"}}))
            .is_err()
    );
    let unknown = projection
        .notification("future/unmodeled", &json!({"new":true}))
        .unwrap();
    assert!(matches!(unknown.as_slice(), [SessionEvent::Unknown { .. }]));
}

#[test]
fn reasoning_summary_content_and_plan_stream_into_neutral_messages_and_reconcile() {
    let mut projection = projection();
    let mut conversation = octarium_domain::ConversationState::default();
    let reasoning = item(
        "reason",
        json!({"type":"reasoning","summary":[],"content":[]}),
    );
    let events = lifecycle(&mut projection, "item/started", reasoning);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::MessageStart { .. }))
    );
    for event in events {
        conversation.apply(event);
    }
    for (method, fields) in [
        ("item/reasoning/summaryPartAdded", json!({"summaryIndex":0})),
        (
            "item/reasoning/summaryTextDelta",
            json!({"summaryIndex":0,"delta":"Checking facts"}),
        ),
        (
            "item/reasoning/textDelta",
            json!({"contentIndex":0,"delta":"Detailed reasoning"}),
        ),
        ("item/reasoning/summaryPartAdded", json!({"summaryIndex":1})),
        (
            "item/reasoning/summaryTextDelta",
            json!({"summaryIndex":1,"delta":"Second part"}),
        ),
    ] {
        let events = delta(&mut projection, method, "reason", fields);
        no_unknown(&events);
        for event in events {
            conversation.apply(event);
        }
    }
    let reason = item(
        "reason",
        json!({"type":"reasoning","summary":["Checking facts","Second part"],"content":["Detailed reasoning"]}),
    );
    for event in lifecycle(&mut projection, "item/completed", reason) {
        conversation.apply(event);
    }
    let plan = item("plan", json!({"type":"plan","text":""}));
    for event in lifecycle(&mut projection, "item/started", plan) {
        conversation.apply(event);
    }
    let events = delta(
        &mut projection,
        "item/plan/delta",
        "plan",
        json!({"delta":"Provisional plan"}),
    );
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::MessageUpdate {
            delta: MessageDelta::Text { .. }
        }
    )));
    for event in events {
        conversation.apply(event);
    }
    for event in lifecycle(
        &mut projection,
        "item/completed",
        item("plan", json!({"type":"plan","text":"Authoritative plan"})),
    ) {
        conversation.apply(event);
    }
    let history = projection.history(None).unwrap();
    assert_eq!(history.entries.len(), 2);
    let SessionEntryKind::Message(reason) = &history.entries[0].kind else {
        panic!("reasoning message absent")
    };
    assert_eq!(
        reason.blocks,
        vec![ContentBlock::Thinking(
            "Checking facts\nSecond part\nDetailed reasoning".into()
        )]
    );
    assert_eq!(
        reason.producer_message_id.as_deref(),
        Some("[\"thread\",\"turn\",\"reason\",0]")
    );
    assert_eq!(
        reason.raw.value()["item"]["summary"],
        json!(["Checking facts", "Second part"])
    );
    let visible: Vec<_> = conversation
        .timeline
        .iter()
        .filter_map(|row| match row {
            octarium_domain::TimelineItem::HistoryMessage(message)
            | octarium_domain::TimelineItem::Message(message) => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(
        visible.len(),
        2,
        "live and committed native items must not duplicate"
    );
    assert_eq!(visible[1].plain_text(), "Authoritative plan");
}

#[test]
fn native_error_retains_reason_on_partial_failure_and_retry_is_not_unknown() {
    let mut projection = projection();
    lifecycle(
        &mut projection,
        "item/started",
        item("answer", json!({"type":"agentMessage","text":""})),
    );
    delta(
        &mut projection,
        "item/agentMessage/delta",
        "answer",
        json!({"delta":"partial"}),
    );
    let retry = projection.notification("error", &json!({"threadId":"thread","turnId":"turn","error":{"message":"temporary"},"willRetry":true})).unwrap();
    assert!(
        retry
            .iter()
            .any(|event| matches!(event, SessionEvent::RetryStart { .. }))
    );
    no_unknown(&retry);
    let events = projection.notification("turn/completed", &json!({"threadId":"thread","turn":{"id":"turn","status":"failed","error":{"message":"actual native failure"}}})).unwrap();
    assert!(events.iter().any(|event| matches!(event, SessionEvent::MessageEnd { message } if message.plain_text()=="partial" && message.failure_message()==Some("actual native failure"))));
}

#[test]
fn tool_progress_is_scoped_and_results_keep_error_and_image_semantics() {
    let mut projection = projection();
    lifecycle(
        &mut projection,
        "item/started",
        item(
            "tool",
            json!({"type":"mcpToolCall","server":"fixture","tool":"lookup","arguments":{},"status":"inProgress"}),
        ),
    );
    let events = delta(
        &mut projection,
        "item/mcpToolCall/progress",
        "tool",
        json!({"message":"Looking up"}),
    );
    assert!(
        matches!(events.as_slice(), [SessionEvent::ToolUpdate { tool_name, tool_call_id, .. }, SessionEvent::ToolOutputUpdated { tool_call_id: output_id, blocks, final_output: false, .. }]
            if tool_name=="fixture.lookup" && tool_call_id == output_id && blocks == &[ContentBlock::Text("Looking up".into())])
    );
    let events = lifecycle(
        &mut projection,
        "item/completed",
        item(
            "tool",
            json!({"type":"mcpToolCall","server":"fixture","tool":"lookup","arguments":{},"status":"completed","result":{"isError":true,"content":[{"type":"text","text":"denied"},{"type":"image","mimeType":"image/png","data":"aW1hZ2U="}]}}),
        ),
    );
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolEnd { is_error: true, .. }))
    );
    let history = projection.history(None).unwrap();
    let SessionEntryKind::Message(response) = &history.entries[1].kind else {
        panic!("tool result absent")
    };
    assert!(response.is_error);
    assert!(
        matches!(&response.blocks[1], ContentBlock::Image { mime_type: Some(mime), data: Some(data) } if mime=="image/png" && data=="aW1hZ2U=")
    );
    let events = projection
        .notification(
            "item/mcpToolCall/progress",
            &json!({"threadId":"thread","turnId":"turn","itemId":"missing","message":"must not bind"}),
        )
        .unwrap();
    assert!(events.is_empty());
    assert_eq!(projection.pending_tool_progress_count, 1);
    assert!(
        !projection
            .items
            .contains_key(&("turn".into(), "missing".into()))
    );
}

#[test]
fn reasoning_and_prose_can_interleave_without_redirecting_or_losing_deltas() {
    let mut projection = projection();
    lifecycle(
        &mut projection,
        "item/started",
        item(
            "reason",
            json!({"type":"reasoning","summary":[],"content":[]}),
        ),
    );
    lifecycle(
        &mut projection,
        "item/started",
        item("answer", json!({"type":"agentMessage","text":""})),
    );
    no_unknown(&delta(
        &mut projection,
        "item/reasoning/summaryTextDelta",
        "reason",
        json!({"summaryIndex":0,"delta":"think"}),
    ));
    no_unknown(&delta(
        &mut projection,
        "item/agentMessage/delta",
        "answer",
        json!({"delta":"answer"}),
    ));
    lifecycle(
        &mut projection,
        "item/completed",
        item(
            "reason",
            json!({"type":"reasoning","summary":["think"],"content":[]}),
        ),
    );
    let events = projection
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn","status":"interrupted"}}),
        )
        .unwrap();
    assert!(events.iter().any(|event| matches!(event, SessionEvent::MessageEnd { message } if message.was_aborted() && message.plain_text()=="answer")));
    assert_eq!(
        projection.history(None).unwrap().entries.len(),
        1,
        "interrupted partial must not become canonical history"
    );
}

#[test]
fn replayed_native_start_does_not_reset_progress_or_allocate_another_invocation() {
    let mut projection = projection();
    let started = item(
        "cmd",
        json!({"type":"commandExecution","command":"echo ok","cwd":"/tmp","status":"inProgress","aggregatedOutput":""}),
    );
    lifecycle(&mut projection, "item/started", started.clone());
    delta(
        &mut projection,
        "item/commandExecution/outputDelta",
        "cmd",
        json!({"delta":"ok"}),
    );
    let bytes = projection.active_bytes;
    let replay = projection.notification(
        "item/started",
        &json!({"threadId":"thread","turnId":"turn","item":started}),
    );
    assert!(replay.is_ok(), "start replay is idempotent: {replay:?}");
    assert!(replay.unwrap().is_empty());
    assert_eq!(projection.active_bytes, bytes);
    assert_eq!(
        projection.items[&("turn".into(), "cmd".into())]["aggregatedOutput"],
        "ok"
    );
    let conflict = item(
        "cmd",
        json!({"type":"commandExecution","command":"different","cwd":"/tmp","status":"inProgress"}),
    );
    assert!(
        projection
            .notification(
                "item/started",
                &json!({"threadId":"thread","turnId":"turn","item":conflict})
            )
            .is_err()
    );
    assert_eq!(projection.active_bytes, bytes);
}

#[test]
fn completing_visible_item_resumes_first_observed_stream_not_lexical_id() {
    let mut projection = projection();
    for id in ["z-first", "a-second", "m-visible"] {
        lifecycle(
            &mut projection,
            "item/started",
            item(id, json!({"type":"agentMessage","text":""})),
        );
    }
    let events = lifecycle(
        &mut projection,
        "item/completed",
        item("m-visible", json!({"type":"agentMessage","text":"done"})),
    );
    let resumes: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::MessageStart { message } => message.raw.value()["item"]["id"]
                .as_str()
                .map(str::to_owned),
            _ => None,
        })
        .collect();
    assert_eq!(resumes, vec!["z-first"]);
}
