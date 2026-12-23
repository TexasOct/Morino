use octarium_domain::ConversationState;

use super::*;

fn start_turn(p: &mut Projection, turn: &str) -> Vec<SessionEvent> {
    p.notification(
        "turn/started",
        &json!({"threadId":"thread","turn":{"id":turn,"status":"inProgress"}}),
    )
    .unwrap()
}

fn lifecycle(p: &mut Projection, method: &str, turn: &str, item: Value) -> Vec<SessionEvent> {
    p.notification(
        method,
        &json!({"threadId":"thread","turnId":turn,"item":item}),
    )
    .unwrap()
}

fn progress(
    p: &mut Projection,
    method: &str,
    turn: &str,
    item_id: &str,
    fields: Value,
) -> Vec<SessionEvent> {
    let mut params = fields;
    params["threadId"] = json!("thread");
    params["turnId"] = json!(turn);
    params["itemId"] = json!(item_id);
    p.notification(method, &params).unwrap()
}

fn finish_turn(p: &mut Projection, turn: &str, status: &str) -> Vec<SessionEvent> {
    p.notification(
        "turn/completed",
        &json!({"threadId":"thread","turn":{"id":turn,"status":status}}),
    )
    .unwrap()
}

#[test]
fn command_deltas_accumulate_and_interrupted_tool_retains_observed_output() {
    let mut p = projection();
    let mut state = ConversationState::default();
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

#[test]
fn early_command_progress_replays_after_turn_and_item_start_in_wire_order() {
    let mut p = projection();
    assert!(
        progress(
            &mut p,
            "item/commandExecution/outputDelta",
            "turn",
            "shell",
            json!({"delta":"first\n"}),
        )
        .is_empty()
    );
    assert!(
        progress(
            &mut p,
            "item/commandExecution/outputDelta",
            "turn",
            "shell",
            json!({"delta":"second\n"}),
        )
        .is_empty()
    );
    let queued_bytes = p.active_bytes;
    assert!(queued_bytes > 0);
    assert_eq!(p.pending_tool_progress_count, 2);

    let events = start_turn(&mut p, "turn");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::AgentStart))
    );
    assert_eq!(p.active_bytes, queued_bytes);

    let started = json!({
        "id":"shell",
        "type":"commandExecution",
        "command":"pwd",
        "cwd":"/fixture",
        "status":"inProgress"
    });
    let events = lifecycle(&mut p, "item/started", "turn", started.clone());
    let tool_start = events
        .iter()
        .position(|event| matches!(event, SessionEvent::ToolStart { .. }))
        .expect("tool start");
    let updates: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            SessionEvent::ToolUpdate { .. } => Some(index),
            _ => None,
        })
        .collect();
    let outputs: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolOutputUpdated {
                blocks,
                final_output: false,
                ..
            } => Some(blocks.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(updates.len(), 2);
    assert!(tool_start < updates[0] && updates[0] < updates[1]);
    assert_eq!(
        outputs,
        vec![
            vec![ContentBlock::Text(String::new())],
            vec![ContentBlock::Text("first\n".into())],
            vec![ContentBlock::Text("first\nsecond\n".into())],
        ]
    );
    assert_eq!(p.pending_tool_progress_count, 0);
    let key = ("turn".to_owned(), "shell".to_owned());
    assert_eq!(p.items[&key]["aggregatedOutput"], "first\nsecond\n");
    assert_eq!(
        p.active_bytes,
        serde_json::to_vec(&started).unwrap().len()
            + serde_json::to_vec(&p.items[&key]).unwrap().len()
    );

    let completed = json!({
        "id":"shell",
        "type":"commandExecution",
        "command":"pwd",
        "cwd":"/fixture",
        "status":"completed",
        "aggregatedOutput":"first\nsecond\n",
        "exitCode":0
    });
    let events = lifecycle(&mut p, "item/completed", "turn", completed);
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolEnd { .. }))
    );
    assert_eq!(p.active_bytes, 0);
}

#[test]
fn early_file_progress_preserves_deltas_and_latest_patch_then_merges_terminal_output() {
    let mut p = projection();
    start_turn(&mut p, "turn");
    assert!(
        progress(
            &mut p,
            "item/fileChange/outputDelta",
            "turn",
            "patch",
            json!({"delta":"first\n"}),
        )
        .is_empty()
    );
    assert!(
        progress(
            &mut p,
            "item/fileChange/patchUpdated",
            "turn",
            "patch",
            json!({"changes":[{"path":"fixture","diff":"+draft"}]}),
        )
        .is_empty()
    );
    assert!(
        progress(
            &mut p,
            "item/fileChange/outputDelta",
            "turn",
            "patch",
            json!({"delta":"second\n"}),
        )
        .is_empty()
    );

    let started = json!({
        "id":"patch",
        "type":"fileChange",
        "status":"inProgress",
        "changes":[]
    });
    let events = lifecycle(&mut p, "item/started", "turn", started);
    assert!(matches!(
        events.first(),
        Some(SessionEvent::ToolStart { .. })
    ));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, SessionEvent::ToolUpdate { .. }))
            .count(),
        3
    );
    let latest = events
        .iter()
        .rev()
        .find_map(|event| match event {
            SessionEvent::ToolOutputUpdated {
                blocks,
                final_output: false,
                ..
            } => Some(blocks.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        latest,
        vec![
            ContentBlock::Text("first\nsecond\n".into()),
            ContentBlock::Text("+draft".into()),
        ]
    );
    assert_eq!(p.pending_tool_progress_count, 0);

    let completed = json!({
        "id":"patch",
        "type":"fileChange",
        "status":"completed",
        "changes":[{"path":"fixture","diff":"+terminal"}]
    });
    let events = lifecycle(&mut p, "item/completed", "turn", completed);
    let result = events
        .iter()
        .find_map(|event| match event {
            SessionEvent::ToolEnd { result, .. } => Some(result),
            _ => None,
        })
        .unwrap();
    assert_eq!(result["content"][0]["text"], "first\nsecond\n");
    assert_eq!(result["content"][1]["text"], "+terminal");
    assert_eq!(p.active_bytes, 0);
    assert_eq!(p.history(None).unwrap().entries.len(), 2);
}

#[test]
fn early_mcp_progress_replays_after_item_start() {
    let mut p = projection();
    start_turn(&mut p, "turn");
    assert!(
        progress(
            &mut p,
            "item/mcpToolCall/progress",
            "turn",
            "tool",
            json!({"message":"one"}),
        )
        .is_empty()
    );
    assert!(
        progress(
            &mut p,
            "item/mcpToolCall/progress",
            "turn",
            "tool",
            json!({"message":"two"}),
        )
        .is_empty()
    );

    let started = json!({
        "id":"tool",
        "type":"mcpToolCall",
        "server":"fixture",
        "tool":"lookup",
        "arguments":{},
        "status":"inProgress"
    });
    let events = lifecycle(&mut p, "item/started", "turn", started);
    let start = events
        .iter()
        .position(|event| matches!(event, SessionEvent::ToolStart { .. }))
        .unwrap();
    let updates: Vec<_> = events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            SessionEvent::ToolUpdate { .. } => Some(index),
            _ => None,
        })
        .collect();
    assert_eq!(updates.len(), 2);
    assert!(start < updates[0] && updates[0] < updates[1]);
    let latest = events
        .iter()
        .rev()
        .find_map(|event| match event {
            SessionEvent::ToolOutputUpdated { blocks, .. } => Some(blocks.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(latest, vec![ContentBlock::Text("two".into())]);
    assert_eq!(p.pending_tool_progress_count, 0);
}

#[test]
fn late_progress_after_turn_settlement_is_ignored_and_never_reopens_stream() {
    let mut p = projection();
    start_turn(&mut p, "old");
    assert!(
        finish_turn(&mut p, "old", "completed")
            .iter()
            .any(|event| matches!(event, SessionEvent::AgentSettled))
    );
    for (method, fields) in [
        ("item/commandExecution/outputDelta", json!({"delta":"late"})),
        ("item/fileChange/outputDelta", json!({"delta":"late"})),
        ("item/fileChange/patchUpdated", json!({"changes":[]})),
        ("item/mcpToolCall/progress", json!({"message":"late"})),
    ] {
        let events = progress(&mut p, method, "old", "missing", fields);
        assert!(events.is_empty());
        assert!(p.turn.is_none());
        assert_eq!(p.active_bytes, 0);
    }

    start_turn(&mut p, "new");
    lifecycle(
        &mut p,
        "item/started",
        "new",
        json!({"id":"answer","type":"agentMessage","text":""}),
    );
    p.notification(
        "item/agentMessage/delta",
        &json!({"threadId":"thread","turnId":"new","itemId":"answer","delta":"new "}),
    )
    .unwrap();
    let before = (p.turn.clone(), p.streaming.clone(), p.active_bytes);
    for (method, fields) in [
        ("item/commandExecution/outputDelta", json!({"delta":"late"})),
        ("item/fileChange/outputDelta", json!({"delta":"late"})),
        ("item/mcpToolCall/progress", json!({"message":"late"})),
    ] {
        let events = progress(&mut p, method, "old", "missing", fields);
        assert!(events.is_empty());
        assert_eq!(
            (p.turn.clone(), p.streaming.clone(), p.active_bytes),
            before
        );
    }
    let events = lifecycle(
        &mut p,
        "item/completed",
        "new",
        json!({"id":"answer","type":"agentMessage","text":"new reply"}),
    );
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::MessageEnd { message } if message.plain_text() == "new reply"
    )));
}

#[test]
fn file_completion_without_start_keeps_buffered_output_and_clears_pending_bytes() {
    let mut p = projection();
    start_turn(&mut p, "turn");
    progress(
        &mut p,
        "item/fileChange/outputDelta",
        "turn",
        "patch",
        json!({"delta":"buffered\n"}),
    );
    progress(
        &mut p,
        "item/fileChange/patchUpdated",
        "turn",
        "patch",
        json!({"changes":[{"path":"fixture","diff":"+draft"}]}),
    );
    assert!(p.active_bytes > 0);

    let completed = json!({
        "id":"patch",
        "type":"fileChange",
        "status":"completed",
        "changes":[{"path":"fixture","diff":"+terminal"}]
    });
    let events = lifecycle(&mut p, "item/completed", "turn", completed);
    assert!(!events.iter().any(|event| matches!(
        event,
        SessionEvent::ToolStart { .. } | SessionEvent::ToolUpdate { .. }
    )));
    let result = events
        .iter()
        .find_map(|event| match event {
            SessionEvent::ToolEnd { result, .. } => Some(result),
            _ => None,
        })
        .unwrap();
    assert_eq!(result["content"][0]["text"], "buffered\n");
    assert_eq!(result["content"][1]["text"], "+terminal");
    assert_eq!(p.active_bytes, 0);
    assert_eq!(p.pending_tool_progress_count, 0);
    assert!(p.pending_tool_progress.is_empty());
    assert!(p.items.is_empty());
    assert_eq!(p.history(None).unwrap().entries.len(), 2);
}

#[test]
fn command_and_mcp_completions_without_start_use_terminal_receipts() {
    for (item, method, update, expected) in [
        (
            json!({
                "id":"shell",
                "type":"commandExecution",
                "command":"pwd",
                "cwd":"/fixture",
                "status":"completed",
                "aggregatedOutput":"terminal output",
                "exitCode":0
            }),
            "item/commandExecution/outputDelta",
            json!({"delta":"streamed output"}),
            "terminal output",
        ),
        (
            json!({
                "id":"tool",
                "type":"mcpToolCall",
                "server":"fixture",
                "tool":"lookup",
                "arguments":{},
                "status":"completed",
                "result":{"content":[{"type":"text","text":"terminal result"}]}
            }),
            "item/mcpToolCall/progress",
            json!({"message":"streamed progress"}),
            "terminal result",
        ),
    ] {
        let mut p = projection();
        start_turn(&mut p, "turn");
        let id = item["id"].as_str().unwrap().to_owned();
        progress(&mut p, method, "turn", &id, update);
        let events = lifecycle(&mut p, "item/completed", "turn", item);
        assert!(!events.iter().any(|event| matches!(
            event,
            SessionEvent::ToolStart { .. } | SessionEvent::ToolUpdate { .. }
        )));
        let result = events
            .iter()
            .find_map(|event| match event {
                SessionEvent::ToolEnd { result, .. } => Some(result),
                _ => None,
            })
            .unwrap();
        assert_eq!(result["content"][0]["text"], expected);
        assert_eq!(p.active_bytes, 0);
        assert!(p.pending_tool_progress.is_empty());
    }
}

#[test]
fn terminal_item_snapshot_consumes_pending_file_output_without_emitting_start() {
    let mut p = projection();
    start_turn(&mut p, "turn");
    progress(
        &mut p,
        "item/fileChange/outputDelta",
        "turn",
        "patch",
        json!({"delta":"buffered\n"}),
    );
    let snapshot = json!({
        "id":"patch",
        "type":"fileChange",
        "status":"completed",
        "changes":[{"path":"fixture","diff":"+terminal"}]
    });
    let events = lifecycle(&mut p, "item/started", "turn", snapshot);
    assert!(!events.iter().any(|event| matches!(
        event,
        SessionEvent::ToolStart { .. } | SessionEvent::ToolUpdate { .. }
    )));
    let result = events
        .iter()
        .find_map(|event| match event {
            SessionEvent::ToolEnd { result, .. } => Some(result),
            _ => None,
        })
        .unwrap();
    assert_eq!(result["content"][0]["text"], "buffered\n");
    assert_eq!(result["content"][1]["text"], "+terminal");
    assert_eq!(p.active_bytes, 0);
    assert!(p.pending_tool_progress.is_empty());
}

#[test]
fn pending_progress_for_another_turn_never_binds_to_a_new_turn() {
    let mut p = projection();
    assert!(
        progress(
            &mut p,
            "item/commandExecution/outputDelta",
            "next",
            "same",
            json!({"delta":"belongs elsewhere"}),
        )
        .is_empty()
    );
    assert!(p.active_bytes > 0);

    start_turn(&mut p, "current");
    assert_eq!(p.active_bytes, 0);
    assert_eq!(p.pending_tool_progress_count, 0);
    let events = lifecycle(
        &mut p,
        "item/started",
        "current",
        json!({
            "id":"same",
            "type":"commandExecution",
            "command":"pwd",
            "cwd":"/fixture",
            "status":"inProgress"
        }),
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolUpdate { .. }))
    );
    assert!(events.iter().all(|event| !matches!(
        event,
        SessionEvent::ToolOutputUpdated { blocks, .. }
            if blocks.contains(&ContentBlock::Text("belongs elsewhere".into()))
    )));
    assert_eq!(
        p.items[&("current".into(), "same".into())]["aggregatedOutput"],
        Value::Null
    );
}

#[test]
fn turn_settlement_drops_unmatched_pending_progress_and_reaccounts_bytes() {
    let mut p = projection();
    start_turn(&mut p, "turn");
    progress(
        &mut p,
        "item/mcpToolCall/progress",
        "turn",
        "ghost",
        json!({"message":"never started"}),
    );
    assert!(p.active_bytes > 0);

    let events = finish_turn(&mut p, "turn", "completed");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::AgentSettled))
    );
    assert_eq!(p.active_bytes, 0);
    assert_eq!(p.pending_tool_progress_count, 0);
    assert!(p.pending_tool_progress.is_empty());
}

#[test]
fn malformed_or_mismatched_progress_remains_a_protocol_error() {
    let mut p = projection();
    start_turn(&mut p, "turn");
    assert!(
        progress(
            &mut p,
            "item/mcpToolCall/progress",
            "turn",
            "tool",
            json!({"message":"ok"}),
        )
        .is_empty()
    );
    let (active, count) = (p.active_bytes, p.pending_tool_progress_count);
    assert_eq!(
        p.notification(
            "item/started",
            &json!({"threadId":"thread","turnId":"turn","item":{
                "id":"tool",
                "type":"commandExecution",
                "command":"pwd",
                "status":"inProgress"
            }}),
        )
        .unwrap_err(),
        "tool progress kind does not match its item"
    );
    assert_eq!(
        (p.active_bytes, p.pending_tool_progress_count),
        (active, count)
    );
    assert!(p.items.is_empty());

    assert_eq!(
        p.notification(
            "item/commandExecution/outputDelta",
            &json!({"threadId":"foreign","turnId":"turn","itemId":"tool","delta":"bad"}),
        )
        .unwrap_err(),
        "foreign Codex thread"
    );
    assert_eq!(
        p.notification(
            "item/commandExecution/outputDelta",
            &json!({"threadId":"thread","turnId":"turn","itemId":"tool","delta":3}),
        )
        .unwrap_err(),
        "invalid command output delta"
    );
    assert_eq!(
        p.notification(
            "item/commandExecution/outputDelta",
            &json!({"threadId":"thread","turnId":"other","itemId":"tool","delta":"bad"}),
        )
        .unwrap_err(),
        "stale tool update"
    );

    let events = finish_turn(&mut p, "turn", "completed");
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::AgentSettled | SessionEvent::TurnEnd { .. }
    )));
    start_turn(&mut p, "two");
    assert!(
        p.notification(
            "item/commandExecution/outputDelta",
            &json!({"threadId":"thread","turnId":"turn","itemId":"tool","delta":"bad"}),
        )
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        p.notification(
            "item/commandExecution/outputDelta",
            &json!({"threadId":"thread","turnId":"unknown","itemId":"tool","delta":"bad"}),
        )
        .unwrap_err(),
        "stale tool update"
    );
}

#[test]
fn pending_progress_capacity_refusal_keeps_existing_state_and_budget() {
    let mut p = projection();
    start_turn(&mut p, "turn");
    for index in 0..MAX_PENDING_TOOL_PROGRESS {
        let id = format!("item-{index}");
        let params = json!({
            "threadId":"thread",
            "turnId":"turn",
            "itemId":id,
            "delta":"x"
        });
        assert!(
            p.notification("item/commandExecution/outputDelta", &params)
                .unwrap()
                .is_empty()
        );
    }
    let before = (
        p.active_bytes,
        p.pending_tool_progress_count,
        p.pending_tool_progress.len(),
    );
    let overflow = json!({
        "threadId":"thread",
        "turnId":"turn",
        "itemId":"overflow",
        "delta":"x"
    });
    assert_eq!(
        p.notification("item/commandExecution/outputDelta", &overflow)
            .unwrap_err(),
        "Codex pending tool progress capacity exceeded"
    );
    assert_eq!(
        (
            p.active_bytes,
            p.pending_tool_progress_count,
            p.pending_tool_progress.len(),
        ),
        before
    );

    let mut p = projection();
    start_turn(&mut p, "turn");
    p.active_bytes = MAX_HISTORY - 16;
    let before = p.active_bytes;
    let large = json!({
        "threadId":"thread",
        "turnId":"turn",
        "itemId":"large",
        "delta":"x".repeat(32)
    });
    assert_eq!(
        p.notification("item/commandExecution/outputDelta", &large)
            .unwrap_err(),
        "Codex pending tool progress capacity exceeded"
    );
    assert_eq!(p.active_bytes, before);
    assert_eq!(p.pending_tool_progress_count, 0);
    assert!(p.pending_tool_progress.is_empty());
}
