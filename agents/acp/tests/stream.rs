use std::time::{Duration, Instant};

use agent_client_protocol::{
    AcpAgentConfig,
    v1::schema::{self, PromptResponse, SessionId, StopReason},
};
use morino_acp::{AcpStream, Event, SessionOptions, StreamError, StreamEvent, StreamProjection};
use morino_domain::{
    ConversationState, TimelineItem,
    session::{
        activity::ActivityState,
        conversation::ConversationPhase,
        event::SessionEvent,
        history::SessionEntryKind,
        message::{ContentBlock, MessageRole},
    },
};
use serde_json::{Value, json};

#[path = "stream/message_state.rs"]
mod message_state;

fn projector() -> (StreamProjection, ConversationState) {
    let mut projection = StreamProjection::new(SessionId::new("session"), "attachment-1".into());
    let mut state = ConversationState::default();
    for event in projection
        .begin_prompt(
            1,
            &[schema::ContentBlock::Text(schema::TextContent::new(
                "hello",
            ))],
        )
        .unwrap()
    {
        state.apply(event);
    }
    (projection, state)
}

fn update(
    projection: &mut StreamProjection,
    state: &mut ConversationState,
    update: Value,
) -> Vec<SessionEvent> {
    let notification =
        serde_json::from_value(json!({"sessionId":"session","update":update})).unwrap();
    let events = projection.notification(&notification).unwrap();
    for event in &events {
        state.apply(event.clone());
    }
    events
}

fn text(value: &str) -> Value {
    json!([{"type":"content","content":{"type":"text","text":value}}])
}

#[test]
fn pending_partial_output_and_explicit_completion_share_the_existing_activity() {
    let (mut projection, mut state) = projector();
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"call","title":"Read","name":"read_file","kind":"read","status":"pending","rawInput":{"path":"file.rs"}}),
    );
    let original = state.activities.values().next().unwrap().clone();
    assert_eq!(original.state, ActivityState::Queued);
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"call","content":text("waiting output")}),
    );
    let activity = state.activities.values().next().unwrap();
    assert_eq!(activity.state, ActivityState::Queued);
    assert_eq!(
        activity.output.as_deref(),
        Some(&[ContentBlock::Text("waiting output".into())][..])
    );
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"call","status":"in_progress","title":"Reading"}),
    );
    assert_eq!(
        state.activities.values().next().unwrap().state,
        ActivityState::Running
    );
    let terminal = json!({"sessionUpdate":"tool_call_update","toolCallId":"call","status":"completed","content":text("final")});
    let events = update(&mut projection, &mut state, terminal.clone());
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                SessionEvent::ToolEnd {
                    state: ActivityState::Succeeded,
                    ..
                }
            ))
            .count(),
        1
    );
    assert!(update(&mut projection, &mut state, terminal).is_empty());
    let activity = state.activities.values().next().unwrap();
    assert_eq!(activity.state, ActivityState::Succeeded);
    assert_eq!(activity.id, original.id);
    assert_eq!(activity.start_sequence, original.start_sequence);
    assert!(activity.output_final);
    assert_eq!(
        activity.output.as_deref(),
        Some(&[ContentBlock::Text("final".into())][..])
    );
}

#[test]
fn cancellation_preserves_domain_abort_semantics_and_prompt_identity() {
    let (mut projection, mut state) = projector();
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_message_chunk","messageId":"message","content":{"type":"text","text":"partial"}}),
    );
    let events = projection
        .finish_prompt(1, &Ok(PromptResponse::new(StopReason::Cancelled)))
        .unwrap();
    let first_id = events
        .iter()
        .find_map(|event| match event {
            SessionEvent::MessageEnd { message } => {
                assert!(message.was_aborted());
                assert_eq!(message.state, Some(ActivityState::Cancelled));
                message.producer_message_id.clone()
            }
            _ => None,
        })
        .unwrap();
    for event in events {
        state.apply(event);
    }
    assert_eq!(
        projection.begin_prompt(1, &[]).unwrap_err(),
        StreamError::ReceiptMismatch
    );
    for event in projection.begin_prompt(2, &[]).unwrap() {
        state.apply(event);
    }
    let events = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_message_chunk","messageId":"message","content":{"type":"text","text":"new turn"}}),
    );
    let next_id = events
        .iter()
        .find_map(|event| match event {
            SessionEvent::MessageStart { message } => message.producer_message_id.clone(),
            _ => None,
        })
        .unwrap();
    assert_ne!(
        first_id, next_id,
        "message identity includes the owning accepted prompt"
    );
}

#[test]
fn completed_snapshots_and_failed_receipts_enter_as_real_terminal_tool_events() {
    for (status, expected) in [
        ("completed", ActivityState::Succeeded),
        ("failed", ActivityState::Failed),
    ] {
        let (mut projection, mut state) = projector();
        let events = update(
            &mut projection,
            &mut state,
            json!({"sessionUpdate":"tool_call","toolCallId":"call","title":"Execute","kind":"execute","status":status,"content":text("receipt")}),
        );
        assert_eq!(state.activities.values().next().unwrap().state, expected);
        assert!(events.iter().any(|event| matches!(event, SessionEvent::ToolEnd { state, execution_duration: None, .. } if *state == expected)));
        let results: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                SessionEvent::EntryAppended { entry } => match &entry.kind {
                    SessionEntryKind::Message(message)
                        if message.role == MessageRole::ToolResult =>
                    {
                        Some(message)
                    }
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].blocks,
            vec![ContentBlock::Text("receipt".into())]
        );
        assert_eq!(results[0].is_error, expected == ActivityState::Failed);
    }
}

#[test]
fn codex_terminal_metadata_appends_output_without_becoming_a_process_or_outcome() {
    let (mut projection, mut state) = projector();
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"call","title":"Command","kind":"execute","status":"in_progress","content":[{"type":"terminal","terminalId":"terminal"}],"_meta":{"terminal_info":{"terminal_id":"terminal","cwd":"/tmp"}}}),
    );
    for _ in 0..2 {
        update(
            &mut projection,
            &mut state,
            json!({"sessionUpdate":"tool_call_update","toolCallId":"call","_meta":{"terminal_output_delta":{"terminal_id":"terminal","data":"same chunk"}}}),
        );
    }
    let activity = state.activities.values().next().unwrap();
    assert_eq!(
        activity.output.as_deref(),
        Some(&[ContentBlock::Text("same chunksame chunk".into())][..])
    );
    assert_eq!(activity.state, ActivityState::Running);
    assert!(
        activity.presentation.as_ref().unwrap().terminal.is_none(),
        "terminal ID is not a process handle"
    );
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"call","_meta":{"terminal_exit":{"terminal_id":"terminal","exit_code":7,"signal":null}}}),
    );
    assert_eq!(
        state.activities.values().next().unwrap().state,
        ActivityState::Running,
        "exit metadata does not substitute for ACP tool status"
    );
    let terminal =
        json!({"sessionUpdate":"tool_call_update","toolCallId":"call","status":"failed"});
    update(&mut projection, &mut state, terminal.clone());
    assert!(update(&mut projection, &mut state, terminal).is_empty());
    assert_eq!(
        state.activities.values().next().unwrap().state,
        ActivityState::Failed
    );
    assert_eq!(
        state.activities.values().next().unwrap().output.as_deref(),
        Some(&[ContentBlock::Text("same chunksame chunk".into())][..])
    );
}

#[test]
fn known_read_tool_accepts_terminal_metadata_without_a_terminal_content_reference() {
    let (mut projection, mut state) = projector();
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"read-command","title":"Read source","kind":"read","status":"in_progress","name":"exec_command"}),
    );
    let id = state.activities.keys().next().unwrap().clone();
    for _ in 0..2 {
        update(
            &mut projection,
            &mut state,
            json!({"sessionUpdate":"tool_call_update","toolCallId":"read-command","_meta":{"terminal_output_delta":{"terminal_id":"read-command","data":"same line\n"}}}),
        );
    }
    let activity = &state.activities[&id];
    assert_eq!(
        activity.output.as_deref(),
        Some(&[ContentBlock::Text("same line\nsame line\n".into())][..])
    );
    assert_eq!(activity.state, ActivityState::Running);
    assert!(activity.presentation.as_ref().unwrap().terminal.is_none());
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"read-command","_meta":{"terminal_exit":{"terminal_id":"read-command","exit_code":0}}}),
    );
    assert_eq!(state.activities[&id].state, ActivityState::Running);
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"read-command","status":"completed"}),
    );
    assert_eq!(state.activities[&id].state, ActivityState::Succeeded);
    assert_eq!(
        state.activities[&id].output.as_deref(),
        Some(&[ContentBlock::Text("same line\nsame line\n".into())][..])
    );
    let orphan = serde_json::from_value(json!({"sessionId":"session","update":{"sessionUpdate":"tool_call_update","toolCallId":"missing","_meta":{"terminal_output_delta":{"terminal_id":"read-command","data":"foreign"}}}})).unwrap();
    assert_eq!(
        projection.notification(&orphan).unwrap_err(),
        StreamError::OrphanTool
    );
}

#[test]
fn interleaved_message_ids_restore_the_correct_stream_and_commit_once() {
    let (mut projection, mut state) = projector();
    for (id, value, thought) in [
        ("a", "thinking", true),
        ("b", "other", false),
        ("a", "answer", false),
    ] {
        update(
            &mut projection,
            &mut state,
            json!({"sessionUpdate":if thought {"agent_thought_chunk"} else {"agent_message_chunk"},"messageId":id,"content":{"type":"text","text":value}}),
        );
    }
    let response = Ok(PromptResponse::new(StopReason::EndTurn));
    let events = projection.finish_prompt(1, &response).unwrap();
    let messages: Vec<_> = events
        .iter()
        .filter_map(|event| {
            if let SessionEvent::MessageEnd { message } = event {
                Some(message)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(messages.len(), 2);
    assert_eq!(
        messages[0].blocks,
        vec![
            ContentBlock::Thinking("thinking".into()),
            ContentBlock::Text("answer".into())
        ]
    );
    assert_eq!(messages[1].blocks, vec![ContentBlock::Text("other".into())]);
    for event in events {
        state.apply(event);
    }
    assert_eq!(
        state.timeline.len(),
        3,
        "one user and two exact assistant messages"
    );
    assert_eq!(state.phase, ConversationPhase::Settled);
}

#[test]
fn settlement_cannot_finish_a_running_tool_and_late_updates_keep_its_identity() {
    let (mut projection, mut state) = projector();
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"background","title":"Background","status":"in_progress"}),
    );
    let id = state.activities.keys().next().unwrap().clone();
    for event in projection
        .finish_prompt(1, &Ok(PromptResponse::new(StopReason::EndTurn)))
        .unwrap()
    {
        state.apply(event);
    }
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert_eq!(state.activities[&id].state, ActivityState::Running);
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"background","status":"failed","content":text("late failure")}),
    );
    assert_eq!(state.activities[&id].state, ActivityState::Failed);
    let foreign = serde_json::from_value(json!({"sessionId":"foreign","update":{"sessionUpdate":"tool_call_update","toolCallId":"background","status":"completed"}})).unwrap();
    assert_eq!(
        projection.notification(&foreign).unwrap_err(),
        StreamError::ForeignSession
    );
    let orphan = serde_json::from_value(json!({"sessionId":"session","update":{"sessionUpdate":"tool_call_update","toolCallId":"missing","status":"completed"}})).unwrap();
    assert_eq!(
        projection.notification(&orphan).unwrap_err(),
        StreamError::OrphanTool
    );
}

#[test]
fn session_usage_is_absolute_without_inventing_model_identity_or_consumption() {
    let mut projection =
        StreamProjection::new(SessionId::new("session"), "usage-attachment".into());
    let mut state = ConversationState::default();
    for (used, size) in [(42, 1000), (42, 1000), (0, 0)] {
        let events = update(
            &mut projection,
            &mut state,
            json!({
                "sessionUpdate":"usage_update", "used":used, "size":size,
                "cost":{"amount":1.25,"currency":"USD"}
            }),
        );
        assert!(matches!(events.as_slice(), [SessionEvent::UsageUpdated(_)]));
        let usage = state.usage.as_ref().unwrap();
        assert_eq!(usage.context_tokens, Some(used));
        assert_eq!(usage.context_window, Some(size));
        assert_eq!(usage.counters_available, Some(false));
        assert!(usage.provider.is_none() && usage.model.is_none());
        assert_eq!(usage.total.total, 0);
        assert_eq!(usage.raw["cost"]["currency"], "USD");
        assert!(state.timeline.is_empty());
    }
    assert_eq!(
        state
            .usage
            .as_ref()
            .unwrap()
            .observation
            .as_ref()
            .unwrap()
            .sequence,
        3
    );
    let foreign = serde_json::from_value(json!({"sessionId":"foreign", "update":{
        "sessionUpdate":"usage_update", "used":900, "size":1000
    }}))
    .unwrap();
    assert_eq!(
        projection.notification(&foreign).unwrap_err(),
        StreamError::ForeignSession
    );
    assert_eq!(state.context_tokens, Some(0));
    // Replaced evidence is not an ever-growing transcript allocation.
    for _ in 0..10_000 {
        update(
            &mut projection,
            &mut state,
            json!({"sessionUpdate":"usage_update", "used":2, "size":10}),
        );
    }
    assert_eq!(state.context_tokens, Some(2));
    assert_eq!(state.usage.as_ref().unwrap().total.total, 0);
}

#[path = "stream/guardian_review.rs"]
mod guardian_review;

#[test]
fn official_sdk_notifications_drive_the_domain_reducer_without_a_second_decoder() {
    for (mode, expected) in [
        ("complete", ActivityState::Succeeded),
        ("orphan", ActivityState::Succeeded),
        ("tool-snapshot", ActivityState::Succeeded),
        ("failed", ActivityState::Failed),
    ] {
        let config = AcpAgentConfig::new("python3").args([
            format!("{}/tests/support/agent.py", env!("CARGO_MANIFEST_DIR")),
            mode.into(),
        ]);
        let mut stream = AcpStream::connect(
            config,
            SessionOptions::new(std::env::current_dir().unwrap()),
            format!("scope-{mode}"),
        )
        .unwrap();
        stream
            .prompt(vec![schema::ContentBlock::Text(schema::TextContent::new(
                "hello",
            ))])
            .unwrap();
        let mut state = ConversationState::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut ignored = 0;
        let mut finished = false;
        while !finished || state.phase != ConversationPhase::Settled {
            for event in stream.poll() {
                match event {
                    StreamEvent::Session(event) => state.apply(event),
                    StreamEvent::ImportedHistoryEntry(entry) => {
                        state.apply(SessionEvent::EntryAppended { entry: *entry })
                    }
                    StreamEvent::Ignored(StreamError::OrphanTool) => ignored += 1,
                    StreamEvent::Refused(error) => panic!("stream refused: {error}"),
                    StreamEvent::Source(Event::PromptFinished { result: Ok(_), .. }) => {
                        finished = true
                    }
                    _ => {}
                }
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(ignored, usize::from(mode == "orphan"));
        assert_eq!(state.activities.len(), 1);
        if mode == "tool-snapshot" {
            assert_eq!(
                state.activities.values().next().unwrap().output.as_deref(),
                Some(&[ContentBlock::Text("recovered output".into())][..])
            );
        }
        assert_eq!(state.activities.values().next().unwrap().state, expected);
        assert!(state.activities.values().next().unwrap().output_final);
        stream.shutdown(Duration::from_secs(3)).unwrap();
    }
}

#[test]
fn live_idless_chunks_segment_across_tool_calls_without_merging_segments() {
    let (mut projection, mut state) = projector();
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"before tool"}}),
    );
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"t-seg","title":"Read","status":"in_progress"}),
    );
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"t-seg","status":"completed"}),
    );
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"after tool"}}),
    );
    for event in projection
        .finish_prompt(1, &Ok(PromptResponse::new(StopReason::EndTurn)))
        .unwrap()
    {
        state.apply(event);
    }
    let assistant_texts: Vec<_> = state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(msg) | TimelineItem::HistoryMessage(msg)
                if msg.role == MessageRole::Assistant
                    && msg
                        .blocks
                        .iter()
                        .any(|b| matches!(b, ContentBlock::Text(_))) =>
            {
                Some(msg.plain_text())
            }
            _ => None,
        })
        .collect();
    assert_eq!(assistant_texts, vec!["before tool", "after tool"]);
}

#[test]
fn reused_message_id_across_tool_calls_keeps_both_assistant_segments() {
    let (mut projection, mut state) = projector();
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_message_chunk","messageId":"m-1","content":{"type":"text","text":"before tool"}}),
    );
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"t-reuse","title":"Read","status":"completed"}),
    );
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_message_chunk","messageId":"m-1","content":{"type":"text","text":"after tool"}}),
    );
    for event in projection
        .finish_prompt(1, &Ok(PromptResponse::new(StopReason::EndTurn)))
        .unwrap()
    {
        state.apply(event);
    }
    let assistant_texts: Vec<_> = state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(msg) | TimelineItem::HistoryMessage(msg)
                if msg.role == MessageRole::Assistant
                    && msg
                        .blocks
                        .iter()
                        .any(|block| matches!(block, ContentBlock::Text(_))) =>
            {
                Some(msg.plain_text())
            }
            _ => None,
        })
        .collect();
    assert_eq!(assistant_texts, vec!["before tool", "after tool"]);
}

#[test]
fn reused_tool_call_id_across_live_turns_creates_distinct_activities() {
    let (mut projection, mut state) = projector();
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"First run","status":"completed"}),
    );
    for event in projection
        .finish_prompt(1, &Ok(PromptResponse::new(StopReason::EndTurn)))
        .unwrap()
    {
        state.apply(event);
    }

    for event in projection
        .begin_prompt(
            2,
            &[schema::ContentBlock::Text(schema::TextContent::new(
                "second turn",
            ))],
        )
        .unwrap()
    {
        state.apply(event);
    }
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Second run","status":"completed"}),
    );
    for event in projection
        .finish_prompt(2, &Ok(PromptResponse::new(StopReason::EndTurn)))
        .unwrap()
    {
        state.apply(event);
    }

    assert_eq!(state.activities.len(), 2);
    assert!(
        state
            .activities
            .values()
            .all(|activity| activity.state == ActivityState::Succeeded)
    );
}

#[test]
fn late_metadata_on_ended_tool_returns_late_update_while_status_flip_conflicts() {
    let (mut projection, mut state) = projector();
    update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Exec","status":"completed"}),
    );

    let late_meta = serde_json::from_value(json!({
        "sessionId": "session",
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_1",
            "_meta": {"terminal_exit": {"terminal_id": "term-1", "exit_code": 0}}
        }
    }))
    .unwrap();
    assert_eq!(
        projection.notification(&late_meta).unwrap_err(),
        StreamError::LateEndedToolUpdate
    );

    let status_flip = serde_json::from_value(json!({
        "sessionId": "session",
        "update": {
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call_1",
            "status": "in_progress"
        }
    }))
    .unwrap();
    assert_eq!(
        projection.notification(&status_flip).unwrap_err(),
        StreamError::ConflictingTool
    );
}

#[test]
fn interleaved_thinking_tools_and_progress_messages_preserve_chronological_entry_order() {
    let (mut projection, mut state) = projector();
    let mut appended_order = Vec::<(
        String,
        Option<String>,
        Vec<ContentBlock>,
        Option<ActivityState>,
    )>::new();
    let record = |events: &[SessionEvent],
                  out: &mut Vec<(
        String,
        Option<String>,
        Vec<ContentBlock>,
        Option<ActivityState>,
    )>| {
        for event in events {
            if let SessionEvent::EntryAppended { entry } = event
                && let SessionEntryKind::Message(message) = &entry.kind
                && let Some(id) = entry.meta.id.clone()
            {
                out.push((
                    id,
                    entry.meta.parent_id.clone(),
                    message.blocks.clone(),
                    message.state,
                ));
            }
        }
    };

    let e = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_thought_chunk","messageId":"step-1","content":{"type":"text","text":"think-1"}}),
    );
    record(&e, &mut appended_order);
    let e = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"tool-1","name":"read_file","title":"Read 1","kind":"read","status":"in_progress"}),
    );
    record(&e, &mut appended_order);
    let e = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"tool-1","status":"completed","content":text("out-1")}),
    );
    record(&e, &mut appended_order);

    // Mid-turn check: tool-1 completion anchored think-1 before tool-1 without settling its state.
    assert!(
        state
            .streaming
            .iter()
            .chain(state.suspended_streams.iter())
            .filter_map(|draft| draft.message.as_ref())
            .all(|msg| msg.state.is_none()),
        "mid-turn provisional anchor must not fabricate a settled message state"
    );
    assert_eq!(appended_order.len(), 3, "think-1 + tool-1 call/result");
    assert_eq!(
        appended_order[0].2,
        vec![ContentBlock::Thinking("think-1".into())]
    );
    assert_eq!(appended_order[0].3, None);
    assert_eq!(
        appended_order[1].1.as_deref(),
        Some(appended_order[0].0.as_str())
    );

    let e = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_message_chunk","messageId":"step-2","content":{"type":"text","text":"progress-1"}}),
    );
    record(&e, &mut appended_order);
    let e = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_thought_chunk","messageId":"step-3","content":{"type":"text","text":"think-2"}}),
    );
    record(&e, &mut appended_order);
    let e = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call","toolCallId":"tool-2","name":"edit_file","title":"Edit 2","kind":"edit","status":"in_progress"}),
    );
    record(&e, &mut appended_order);
    let e = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"tool_call_update","toolCallId":"tool-2","status":"completed","content":text("out-2")}),
    );
    record(&e, &mut appended_order);
    let e = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_message_chunk","messageId":"step-4","content":{"type":"text","text":"progress-2"}}),
    );
    record(&e, &mut appended_order);
    let e = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_thought_chunk","messageId":"step-5","content":{"type":"text","text":"think-3"}}),
    );
    record(&e, &mut appended_order);
    let e = update(
        &mut projection,
        &mut state,
        json!({"sessionUpdate":"agent_message_chunk","messageId":"step-6","content":{"type":"text","text":"final-text"}}),
    );
    record(&e, &mut appended_order);

    let finish_events = projection
        .finish_prompt(1, &Ok(PromptResponse::new(StopReason::EndTurn)))
        .unwrap();
    for event in finish_events {
        state.apply(event);
    }

    let summary: Vec<_> = state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::HistoryMessage(msg) | TimelineItem::Message(msg) => {
                let tag = match &msg.role {
                    MessageRole::User => format!("user:{}", msg.plain_text()),
                    MessageRole::ToolResult => {
                        format!("result:{}", msg.tool_name.as_deref().unwrap_or(""))
                    }
                    MessageRole::Assistant => match msg.blocks.as_slice() {
                        [ContentBlock::Thinking(t)] => format!("think:{t}"),
                        [ContentBlock::Text(t)] => format!("text:{t}"),
                        [ContentBlock::ToolCall { name, .. }] => format!("call:{name}"),
                        _ => "other".into(),
                    },
                    _ => "other".into(),
                };
                Some((tag, msg.state))
            }
            _ => None,
        })
        .collect();

    let tags: Vec<_> = summary.iter().map(|(tag, _)| tag.as_str()).collect();
    assert_eq!(
        tags,
        vec![
            "user:hello",
            "think:think-1",
            "call:read_file",
            "result:read_file",
            "text:progress-1",
            "think:think-2",
            "call:edit_file",
            "result:edit_file",
            "text:progress-2",
            "think:think-3",
            "text:final-text",
        ]
    );
    assert!(
        summary
            .iter()
            .all(|(_, st)| *st == Some(ActivityState::Succeeded)),
        "every settled message must carry Succeeded: {summary:?}"
    );
}
