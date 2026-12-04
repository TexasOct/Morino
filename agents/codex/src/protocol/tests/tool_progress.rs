use super::*;

#[test]
fn command_deltas_accumulate_and_interrupted_tool_retains_observed_output() {
    let mut p = projection();
    let mut state = octarium_domain::ConversationState::default();
    for event in p.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"shell","type":"commandExecution","command":"fixture","status":"inProgress"}})).unwrap() { state.apply(event); }
    for text in ["first\n", "second\n"] {
        for event in p
            .notification(
                "item/commandExecution/outputDelta",
                &json!({"threadId":"thread","turnId":"turn","itemId":"shell","delta":text}),
            )
            .unwrap()
        {
            state.apply(event);
        }
    }
    assert_eq!(
        state
            .activities
            .values()
            .next()
            .unwrap()
            .latest
            .as_ref()
            .unwrap()["content"][0]["text"],
        "first\nsecond\n"
    );
    for event in p
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn","status":"interrupted"}}),
        )
        .unwrap()
    {
        state.apply(event);
    }
    let activity = state.activities.values().next().unwrap();
    assert_eq!(activity.state, octarium_domain::ActivityState::Interrupted);
    assert_eq!(
        activity.latest.as_ref().unwrap()["content"][0]["text"],
        "first\nsecond\n"
    );
    assert!(p.history(None).unwrap().entries.is_empty());
}

#[test]
fn interrupted_patch_and_mcp_tools_keep_latest_observed_progress() {
    for (item, method, update, expected) in [
        (
            json!({"id":"tool","type":"fileChange","status":"inProgress","changes":[]}),
            "item/fileChange/patchUpdated",
            json!({"changes":[{"path":"fixture","diff":"+observed patch"}]}),
            "+observed patch",
        ),
        (
            json!({"id":"tool","type":"mcpToolCall","tool":"fixture","server":"local","status":"inProgress"}),
            "item/mcpToolCall/progress",
            json!({"message":"observed MCP progress"}),
            "observed MCP progress",
        ),
    ] {
        let mut p = projection();
        p.notification(
            "item/started",
            &json!({"threadId":"thread","turnId":"turn","item":item}),
        )
        .unwrap();
        let mut params = update;
        params["threadId"] = json!("thread");
        params["turnId"] = json!("turn");
        params["itemId"] = json!("tool");
        p.notification(method, &params).unwrap();
        let events = p
            .notification(
                "turn/completed",
                &json!({"threadId":"thread","turn":{"id":"turn","status":"interrupted"}}),
            )
            .unwrap();
        let result = events
            .iter()
            .find_map(|event| match event {
                SessionEvent::ToolOutputUpdated {
                    blocks,
                    final_output: true,
                    ..
                } => Some(blocks),
                _ => None,
            })
            .unwrap();
        assert_eq!(result[0], ContentBlock::Text(expected.into()));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, SessionEvent::ToolEnd { .. }))
        );
        assert!(events.iter().any(|event| matches!(
            event,
            SessionEvent::ToolStateUpdated {
                state: octarium_domain::ActivityState::Interrupted,
                ..
            }
        )));
        assert!(p.history(None).unwrap().entries.is_empty());
        assert_eq!(p.active_bytes, 0);
    }
}

#[test]
fn file_output_chunks_and_patch_snapshots_preserve_both_channels() {
    let mut p = projection();
    p.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"patch","type":"fileChange","status":"inProgress","changes":[]}})).unwrap();
    for (method, update) in [
        ("item/fileChange/outputDelta", json!({"delta":"first\n"})),
        (
            "item/fileChange/patchUpdated",
            json!({"changes":[{"path":"fixture","diff":"+patch"}]}),
        ),
        ("item/fileChange/outputDelta", json!({"delta":"second\n"})),
    ] {
        let mut params = update;
        params["threadId"] = json!("thread");
        params["turnId"] = json!("turn");
        params["itemId"] = json!("patch");
        p.notification(method, &params).unwrap();
    }
    let events = p
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn","status":"interrupted"}}),
        )
        .unwrap();
    let result = events
        .iter()
        .find_map(|event| match event {
            SessionEvent::ToolOutputUpdated {
                blocks,
                final_output: true,
                ..
            } => Some(blocks),
            _ => None,
        })
        .unwrap();
    assert_eq!(result[0], ContentBlock::Text("first\nsecond\n".into()));
    assert_eq!(result[1], ContentBlock::Text("+patch".into()));
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolEnd { .. }))
    );
    assert!(p.history(None).unwrap().entries.is_empty());
}

#[test]
fn successful_file_completion_preserves_observed_output_and_terminal_diff() {
    let mut p = projection();
    p.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"patch","type":"fileChange","status":"inProgress","changes":[]}})).unwrap();
    for chunk in ["first\n", "second\n"] {
        p.notification(
            "item/fileChange/outputDelta",
            &json!({"threadId":"thread","turnId":"turn","itemId":"patch","delta":chunk}),
        )
        .unwrap();
    }
    p.notification("item/fileChange/patchUpdated", &json!({"threadId":"thread","turnId":"turn","itemId":"patch","changes":[{"path":"fixture","diff":"stale"}]})).unwrap();
    let item = json!({"id":"patch","type":"fileChange","status":"completed","changes":[{"path":"fixture","diff":"+terminal"}]});
    let events = p
        .notification(
            "item/completed",
            &json!({"threadId":"thread","turnId":"turn","item":item}),
        )
        .unwrap();
    let result = events
        .iter()
        .find_map(|event| match event {
            SessionEvent::ToolEnd { result, .. } => Some(result),
            _ => None,
        })
        .unwrap();
    assert_eq!(result["content"][0]["text"], "first\nsecond\n");
    assert_eq!(result["content"][1]["text"], "+terminal");
    let history = p.history(None).unwrap();
    let SessionEntryKind::Message(message) = &history.entries[1].kind else {
        panic!("result missing")
    };
    assert_eq!(
        message.blocks,
        vec![
            ContentBlock::Text("first\nsecond\n".into()),
            ContentBlock::Text("+terminal".into())
        ]
    );
    assert_eq!(
        message.raw.value()["item"],
        item,
        "native evidence must stay unmodified"
    );
    assert!(message.coverage.additional().is_empty());
    assert_eq!(p.active_bytes, 0);
}

#[test]
fn prose_content_is_not_duplicated_as_additional_source_payload() {
    let mut p = projection();
    p.commit(&json!({"turnId":"turn","item":{"id":"answer","type":"agentMessage","text":"answer","futureMetadata":{"keep":true}}})).unwrap();
    let batch = p.history(None).unwrap();
    let SessionEntryKind::Message(message) = &batch.entries[0].kind else {
        panic!("message missing")
    };
    assert_eq!(message.plain_text(), "answer");
    assert_eq!(
        message.coverage.additional(),
        &[json!({"futureMetadata":{"keep":true}})]
    );
    assert_eq!(
        message.raw.value()["item"]["text"],
        "answer",
        "full source evidence retained"
    );
}
