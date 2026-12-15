use octarium_domain::session::{
    activity::ActivityState,
    conversation::{HistoryApplyMode, HistoryEffect, TimelineItem, TimelineSource},
    projection::ConversationState,
};
use octarium_pi::{
    history::entry::decode_history_batch,
    protocol::{PiEvent, normalize_message},
};
use serde_json::{Value, json};

#[test]
fn rpc_get_entries_fixture_replays_identically_from_full_or_cursor_batches() {
    let response: Value = serde_json::from_str(include_str!("../fixtures/pi_get_entries.json"))
        .expect("valid get_entries response fixture");
    assert_eq!(response["command"], "get_entries");
    assert_eq!(response["success"], true);
    let data = response["data"].clone();
    let entries = data["entries"].as_array().expect("entries array");
    let batch = decode_history_batch(data.clone());
    let mut full = ConversationState::default();
    assert_eq!(
        full.apply_history_batch(batch, HistoryApplyMode::Full),
        vec![HistoryEffect::SessionName(Some("Check session".into()))]
    );

    let mut incremental = ConversationState::default();
    for chunk in entries.chunks(5) {
        let leaf = chunk.last().unwrap()["id"].clone();
        incremental.apply_history_batch(
            decode_history_batch(json!({"entries": chunk, "leafId": leaf})),
            HistoryApplyMode::Incremental,
        );
    }
    // A repeated cursor page must not add messages, markers, or activities.
    incremental.apply_history_batch(
        decode_history_batch(json!({"entries": &entries[15..], "leafId": "user-after"})),
        HistoryApplyMode::Incremental,
    );

    assert_eq!(incremental.timeline, full.timeline);
    assert_eq!(incremental.activities, full.activities);
    assert_eq!(incremental.history_entries, full.history_entries);
    assert_eq!(
        incremental.hidden_history_entries,
        full.hidden_history_entries
    );
    assert_eq!(full.last_entry_id.as_deref(), Some("user-after"));
    assert_eq!(full.leaf_id.as_deref(), Some("user-after"));
    assert_eq!(full.history_entries.len(), entries.len());
    assert_eq!(
        full.history_entries[0].id.as_deref(),
        Some("system-initial")
    );
    assert_eq!(
        full.history_entries[1].parent_id.as_deref(),
        Some("system-initial")
    );
    assert_eq!(
        full.history_entries[1].timestamp.as_deref(),
        Some("2025-01-01T00:00:01.000Z")
    );
    assert_eq!(full.current_provider.as_deref(), Some("anthropic"));
    assert_eq!(full.current_model.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(full.current_thinking_level.as_deref(), Some("high"));
    assert_eq!(full.activities.len(), 3);
    assert_eq!(
        full.activities["background-task:task-42"].state,
        ActivityState::Succeeded
    );
    assert_eq!(
        full.activities["subagent:agent-a"].state,
        ActivityState::Succeeded
    );
    assert_eq!(
        full.activities["subagent:agent-b"].state,
        ActivityState::Failed
    );
    assert_eq!(
        full.activities["background-task:task-42"]
            .source_tool_call_id
            .as_deref(),
        Some("call-bg")
    );
    assert_eq!(
        full.activities["subagent:agent-a"]
            .source_tool_call_id
            .as_deref(),
        Some("call-agent")
    );
    assert!(full.timeline.iter().all(|item| match item {
        TimelineItem::HistoryMessage(message) => !message.plain_text().contains("Private"),
        TimelineItem::Unknown(item) => item.label == "Unknown entry: future_entry",
        _ => true,
    }));
    assert_eq!(
        full.timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Unknown(_)))
            .count(),
        1
    );
    assert_eq!(
        full.timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Marker(_)))
            .count(),
        5
    );
    assert!(matches!(
        full.timeline.last(),
        Some(TimelineItem::HistoryMessage(message)) if message.plain_text() == "Thanks"
    ));
    assert_eq!(
        full.timeline
            .iter()
            .filter_map(|item| match item {
                TimelineItem::HistoryMessage(message) => Some(message.plain_text()),
                TimelineItem::Compaction(item) => item.summary.as_ref().map(|m| m.plain_text()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec![
            "Run the checks",
            "Starting checks.\nTool: bg_run",
            "Started task",
            "Started agents",
            "One task running",
            "Checks are running",
            "Earlier checks were reviewed.",
            "Checks continue.",
            "Thanks"
        ]
    );
}

#[test]
fn history_projection_applies_visibility_metadata_order_and_unknown_fallback() {
    let batch = decode_history_batch(json!({
        "leafId":"later-1",
        "entries":[
            {"type":"message","id":"system-1","parentId":null,"timestamp":"2025-01-01T00:00:00Z","message":{"role":"system","content":"prompt checkpoint"}},
            {"type":"message","id":"user-1","parentId":"system-1","message":{"role":"user","content":"hello"}},
            {"type":"message","id":"assistant-1","message":{"role":"assistant","content":"hi"}},
            {"type":"model_change","id":"model-1","provider":"openai","modelId":"gpt-4o"},
            {"type":"thinking_level_change","id":"thinking-1","thinkingLevel":"high"},
            {"type":"usage","id":"usage-1","tokens":10},
            {"type":"custom","id":"state-1","customType":"extension-state","data":{"answer":42}},
            {"type":"custom_message","id":"hidden-1","customType":"hidden-context","content":"secret","display":false},
            {"type":"custom_message","id":"visible-1","customType":"notice","content":"visible custom","display":true},
            {"type":"label","id":"label-1","targetId":"user-1","label":"checkpoint"},
            {"type":"session_info","id":"info-1","name":"Named session"},
            {"type":"branch_summary","id":"branch-1","summary":"branch summary"},
            {"type":"compaction","id":"compact-1","summary":"compact summary"},
            {"type":"future_entry","id":"future-1","payload":{"answer":42}},
            {"type":"message","id":"later-1","message":{"role":"user","content":"after unknown"}}
        ]
    }));
    let mut state = ConversationState::default();

    let effects = state.apply_history_batch(batch, HistoryApplyMode::Full);

    assert_eq!(
        effects,
        vec![HistoryEffect::SessionName(Some("Named session".into()))]
    );
    assert_eq!(state.last_entry_id.as_deref(), Some("later-1"));
    assert_eq!(state.leaf_id.as_deref(), Some("later-1"));
    assert_eq!(state.current_provider.as_deref(), Some("openai"));
    assert_eq!(state.current_model.as_deref(), Some("gpt-4o"));
    assert_eq!(state.current_thinking_level.as_deref(), Some("high"));
    assert_eq!(state.history_entries.len(), 15);
    assert_eq!(state.history_entries[0].id.as_deref(), Some("system-1"));
    assert_eq!(state.history_entries[0].parent_id, None);
    assert_eq!(
        state.history_entries[0].timestamp.as_deref(),
        Some("2025-01-01T00:00:00Z")
    );

    let rendered = state
        .timeline
        .iter()
        .map(|item| match item {
            TimelineItem::HistoryMessage(message) => message.plain_text(),
            TimelineItem::Compaction(item) => item
                .summary
                .as_ref()
                .map(|m| m.plain_text())
                .unwrap_or_default(),
            TimelineItem::Marker(marker) => marker.title.clone(),
            TimelineItem::Hook(hook) => hook.event_name.clone(),
            TimelineItem::HookRetention(retained) => {
                format!("{} observations omitted", retained.omitted_observations)
            }
            TimelineItem::Unknown(item) => item.label.clone(),
            TimelineItem::Message(_)
            | TimelineItem::WorkDuration(_)
            | TimelineItem::Notification { .. }
            | TimelineItem::Diagnostic { .. } => "live".into(),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        rendered,
        vec![
            "hello",
            "hi",
            "Model changed",
            "Thinking level changed",
            "visible custom",
            "branch summary",
            "compact summary",
            "Unknown entry: future_entry",
            "after unknown",
        ]
    );
    assert!(
        !rendered
            .iter()
            .any(|text| text.contains("prompt checkpoint"))
    );
    assert!(!rendered.iter().any(|text| text.contains("secret")));
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Unknown(_)))
            .count(),
        1
    );
}

#[test]
fn full_and_incremental_history_share_cursor_deduplication_and_reset_rules() {
    let mut state = ConversationState::default();
    state.drafts.prompt = "keep draft".into();
    state.apply_history_batch(
        decode_history_batch(json!({
            "leafId":"b",
            "entries":[
                {"type":"message","id":"a","message":{"role":"user","content":"a"}},
                {"type":"message","id":"b","message":{"role":"assistant","content":"b"}}
            ]
        })),
        HistoryApplyMode::Full,
    );
    state.apply_history_batch(
        decode_history_batch(json!({
            "leafId":"d",
            "entries":[
                {"type":"message","id":"b","message":{"role":"assistant","content":"duplicate"}},
                {"type":"usage","id":"c"},
                {"type":"message","id":"d","message":{"role":"user","content":"d"}}
            ]
        })),
        HistoryApplyMode::Incremental,
    );
    state.apply_history_batch(
            decode_history_batch(json!({
                "leafId":"d",
                "entries":[{"type":"message","id":"d","message":{"role":"user","content":"duplicate d"}}]
            })),
            HistoryApplyMode::Incremental,
        );

    state.apply_history_batch(
        decode_history_batch(json!({
            "leafId":"new-leaf",
            "entries":[{"type":"message","id":"a","message":{"role":"user","content":"old page"}}]
        })),
        HistoryApplyMode::Incremental,
    );

    assert_eq!(state.last_entry_id.as_deref(), Some("d"));
    assert_eq!(state.leaf_id.as_deref(), Some("new-leaf"));
    // There are four native IDs. Conflicting replays of a, b and d retain one
    // extra metadata row each so branch proof cannot mistake them for exact
    // confirmations. They do not add a second rendered message.
    let mut counts = std::collections::BTreeMap::new();
    for entry in &state.history_entries {
        *counts.entry(entry.id.as_deref().unwrap()).or_insert(0) += 1;
    }
    assert_eq!(
        counts,
        std::collections::BTreeMap::from([("a", 2), ("b", 2), ("c", 1), ("d", 2)])
    );
    assert_eq!(state.history_entries.len(), 7);
    assert_eq!(
        state
            .timeline
            .iter()
            .filter_map(|item| match item {
                TimelineItem::HistoryMessage(message) => Some(message.plain_text()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        ["a", "b", "d"],
        "conflicting pages cannot replace the installed body"
    );
    for _ in 0..3 {
        state.apply_history_batch(
            decode_history_batch(json!({
                "leafId":"new-leaf",
                "entries":[
                    {"type":"message","id":"a","message":{"role":"user","content":"old page"}},
                    {"type":"message","id":"b","message":{"role":"assistant","content":"duplicate"}},
                    {"type":"message","id":"d","message":{"role":"user","content":"duplicate d"}}
                ]
            })),
            HistoryApplyMode::Incremental,
        );
        assert_eq!(
            state.history_entries.len(),
            7,
            "ambiguity evidence is bounded per ID"
        );
    }
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::HistoryMessage(_)))
            .count(),
        3
    );

    state.apply(PiEvent::MessageEnd {
        message: normalize_message(json!({"role":"assistant","content":"live"})),
    });
    state.apply_history_batch(
        decode_history_batch(json!({
            "leafId":"fresh",
            "entries":[{"type":"message","id":"fresh","message":{"role":"user","content":"fresh"}}]
        })),
        HistoryApplyMode::Full,
    );

    assert_eq!(state.drafts.prompt, "keep draft");
    assert_eq!(state.last_entry_id.as_deref(), Some("fresh"));
    assert_eq!(state.history_entries.len(), 1);
    assert!(matches!(state.timeline[0], TimelineItem::HistoryMessage(_)));
    assert!(matches!(state.timeline[1], TimelineItem::Message(_)));
}

#[test]
fn history_replay_reconciles_persisted_live_messages_and_markers() {
    let mut state = ConversationState::default();
    state.apply_history_batch(
            decode_history_batch(json!({
                "leafId":"a",
                "entries":[
                    {"type":"message","id":"a","message":{"role":"user","content":"start","timestamp":0}}
                ]
            })),
            HistoryApplyMode::Full,
        );

    state.apply(PiEvent::MessageEnd {
        message: normalize_message(
            json!({"role":"assistant","content":"live answer","timestamp":1}),
        ),
    });
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(json!({
            "role":"custom",
            "customType":"notice",
            "display":true,
            "content":"visible custom",
            "timestamp":2
        })),
    });
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(json!({
            "role":"custom",
            "customType":"background-task-notification",
            "display":true,
            "content":"<background-task>done</background-task>",
            "details":{"id":"task-1","name":"Build","status":"completed"},
            "timestamp":2
        })),
    });

    state.apply_history_batch(
            decode_history_batch(json!({
                "leafId":"c",
                "entries":[
                    {"type":"message","id":"b","message":{"role":"assistant","content":"live answer","timestamp":1}},
                    {"type":"custom_message","id":"visible-custom","customType":"notice","display":true,"content":"visible custom"},
                    {"type":"custom_message","id":"c","customType":"background-task-notification","display":true,"content":"<background-task>done</background-task>","details":{"id":"task-1","name":"Build","status":"completed"}}
                ]
            })),
            HistoryApplyMode::Incremental,
        );

    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::HistoryMessage(_)))
            .count(),
        3
    );
    assert!(
        !state
            .timeline
            .iter()
            .any(|item| matches!(item, TimelineItem::Message(_)))
    );
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Marker(_)))
            .count(),
        1
    );
    assert!(state.timeline.iter().any(|item| matches!(
        item,
        TimelineItem::Marker(marker) if marker.source == TimelineSource::History
    )));

    state.apply(PiEvent::MessageEnd {
        message: normalize_message(
            json!({"role":"assistant","content":"second answer","timestamp":3}),
        ),
    });
    state.apply_history_batch(
            decode_history_batch(json!({
                "leafId":"d",
                "entries":[
                    {"type":"message","id":"a","message":{"role":"user","content":"start","timestamp":0}},
                    {"type":"message","id":"b","message":{"role":"assistant","content":"live answer","timestamp":1}},
                    {"type":"custom_message","id":"visible-custom","customType":"notice","display":true,"content":"visible custom"},
                    {"type":"custom_message","id":"c","customType":"background-task-notification","display":true,"content":"<background-task>done</background-task>","details":{"id":"task-1","name":"Build","status":"completed"}},
                    {"type":"message","id":"d","message":{"role":"assistant","content":"second answer","timestamp":3}}
                ]
            })),
            HistoryApplyMode::Full,
        );

    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::HistoryMessage(_)))
            .count(),
        4
    );
    assert!(
        !state
            .timeline
            .iter()
            .any(|item| matches!(item, TimelineItem::Message(_)))
    );
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Marker(_)))
            .count(),
        1
    );
}

#[test]
fn incremental_reconciliation_preserves_history_item_order() {
    let mut state = ConversationState::default();
    state.apply_history_batch(
        decode_history_batch(json!({
            "leafId":"start",
            "entries":[
                {"type":"message","id":"start","message":{"role":"user","content":"start"}}
            ]
        })),
        HistoryApplyMode::Full,
    );
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(json!({"role":"assistant","content":"first","timestamp":1})),
    });
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(json!({"role":"assistant","content":"second","timestamp":2})),
    });

    state.apply_history_batch(
            decode_history_batch(json!({
                "leafId":"second",
                "entries":[
                    {"type":"message","id":"first","message":{"role":"assistant","content":"first","timestamp":1}},
                    {"type":"model_change","id":"model","provider":"openai","modelId":"gpt-4o"},
                    {"type":"message","id":"second","message":{"role":"assistant","content":"second","timestamp":2}}
                ]
            })),
            HistoryApplyMode::Incremental,
        );

    let rendered = state
        .timeline
        .iter()
        .map(|item| match item {
            TimelineItem::HistoryMessage(message) | TimelineItem::Message(message) => {
                message.plain_text()
            }
            TimelineItem::Marker(marker) => marker.title.clone(),
            TimelineItem::Compaction(item) => item
                .summary
                .as_ref()
                .map(|m| m.plain_text())
                .unwrap_or_default(),
            TimelineItem::Notification { message, .. } => message.clone(),
            TimelineItem::Diagnostic { message, .. } => message.clone(),
            TimelineItem::Hook(hook) => hook.event_name.clone(),
            TimelineItem::HookRetention(retained) => {
                format!("{} observations omitted", retained.omitted_observations)
            }
            TimelineItem::Unknown(item) => item.label.clone(),
            TimelineItem::WorkDuration(elapsed) => format!("worked {}s", elapsed.as_secs()),
        })
        .collect::<Vec<_>>();
    assert_eq!(rendered, vec!["start", "first", "Model changed", "second"]);
}

#[test]
fn ordinary_persisted_custom_messages_require_an_exact_payload_match() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(json!({
            "role":"custom",
            "customType":"notice",
            "display":true,
            "content":"same content",
            "timestamp":1
        })),
    });

    state.apply_history_batch(
            decode_history_batch(json!({
                "leafId":"persisted-custom",
                "entries":[
                    {"type":"message","id":"persisted-custom","message":{"role":"custom","customType":"notice","display":true,"content":"same content","timestamp":2}}
                ]
            })),
            HistoryApplyMode::Incremental,
        );

    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::HistoryMessage(_)))
            .count(),
        1
    );
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|item| matches!(item, TimelineItem::Message(_)))
            .count(),
        1
    );
}

#[test]
fn ordinary_message_with_spoofed_wrapper_tag_cannot_gain_semantic_reconciliation() {
    let mut state = ConversationState::default();
    let live = json!({"role":"custom","customType":"notice","display":true,"content":"same content","timestamp":1});
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(live),
    });
    let saved_payload = json!({"type":"custom_message","role":"custom","customType":"notice","display":true,"content":"same content","timestamp":2});
    state.apply_history_batch(decode_history_batch(json!({
        "leafId":"ordinary","entries":[{"type":"message","id":"ordinary","message":saved_payload}]
    })), HistoryApplyMode::Incremental);
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|row| matches!(row, TimelineItem::Message(_)))
            .count(),
        1
    );
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|row| matches!(row, TimelineItem::HistoryMessage(_)))
            .count(),
        1
    );
    assert!(
        matches!(state.timeline.iter().find(|row| matches!(row, TimelineItem::HistoryMessage(_))).unwrap(),
        TimelineItem::HistoryMessage(message) if message.raw == saved_payload)
    );
}

#[test]
fn full_replay_keeps_terminal_history_over_stale_live_activity() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::ToolStart {
        tool_call_id: "call-live".into(),
        tool_name: "bg_run".into(),
        args: json!({}),
    });
    state.apply(PiEvent::ToolEnd {
        tool_call_id: "call-live".into(),
        tool_name: "bg_run".into(),
        execution_duration: None,
        result: json!({"details":{"task":{"id":"task-1","name":"Build","status":"running"}}}),
        is_error: false,
    });

    state.apply_history_batch(
            decode_history_batch(json!({
                "leafId":"done",
                "entries":[
                    {"type":"message","id":"launch","message":{"role":"toolResult","toolCallId":"call-history","content":"started","details":{"task":{"id":"task-1","name":"Build","status":"running"}}}},
                    {"type":"custom_message","id":"done","customType":"background-task-notification","display":true,"content":"done","details":{"id":"task-1","name":"Build","status":"completed"}}
                ]
            })),
            HistoryApplyMode::Full,
        );

    let activity = &state.activities["background-task:task-1"];
    assert_eq!(activity.state, ActivityState::Succeeded);
    assert_eq!(
        activity.source_tool_call_id.as_deref(),
        Some("call-history")
    );
    assert!(!activity.history_derived);
}

#[test]
fn history_usage_restores_context_tokens() {
    let mut state = ConversationState::default();
    let batch = decode_history_batch(json!({
        "leafId": "assistant-1",
        "entries": [
            {"type":"message","id":"user-1","message":{"role":"user","content":"hello"}},
            {
                "type":"message",
                "id":"assistant-1",
                "parentId":"user-1",
                "message":{
                    "role":"assistant",
                    "content":[{"type":"text","text":"hi"}],
                    "usage":{"input":100,"cacheRead":200,"cacheWrite":0,"totalTokens":500}
                }
            }
        ]
    }));
    state.apply_history_batch(batch, HistoryApplyMode::Full);
    assert_eq!(state.context_tokens, Some(300));
}
