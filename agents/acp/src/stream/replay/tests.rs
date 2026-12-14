use octarium_domain::session::{activity::ActivityState, message::ContentBlock};
use serde_json::{Value, json};

use super::*;

mod capacity;

fn updates(values: Vec<Value>) -> Vec<acp::SessionNotification> {
    values
        .into_iter()
        .map(|update| {
            serde_json::from_value(json!({"sessionId":"native","update":update})).unwrap()
        })
        .collect()
}
fn text(kind: &str, value: &str) -> Value {
    json!({"sessionUpdate":kind,"content":{"type":"text","text":value}})
}
fn messages(batch: &HistoryBatch) -> Vec<&NormalizedMessage> {
    batch
        .entries
        .iter()
        .map(|entry| match &entry.kind {
            SessionEntryKind::Message(message) => message,
            _ => panic!("expected message"),
        })
        .collect()
}
fn project(
    attachment: &str,
    values: Vec<Value>,
) -> (StreamProjection, HistoryBatch, Vec<StreamEvent>) {
    let mut projection = StreamProjection::new(acp::SessionId::new("native"), attachment.into());
    let (batch, events) = projection
        .replay(updates(values), "authority".into())
        .unwrap();
    (projection, batch, events)
}

#[test]
fn chronological_segments_and_explicit_user_ids_survive_repeated_loads() {
    let mut first_user = text("user_message_chunk", "hello ");
    first_user["messageId"] = json!("user-a");
    let mut second_chunk = text("user_message_chunk", "world");
    second_chunk["messageId"] = json!("user-a");
    let mut next_user = text("user_message_chunk", "distinct user");
    next_user["messageId"] = json!("user-b");
    let values = vec![
        first_user,
        second_chunk,
        next_user,
        text("agent_message_chunk", "before"),
        json!({"sessionUpdate":"tool_call","toolCallId":"read","title":"Read","kind":"read","status":"in_progress","rawInput":{"path":"a"}}),
        json!({"sessionUpdate":"tool_call_update","toolCallId":"read","status":"completed","content":[{"type":"content","content":{"type":"text","text":"contents"}}]}),
        text("agent_message_chunk", "after"),
    ];
    let (_, batch, events) = project("attachment-a", values.clone());
    let (_, again, _) = project("attachment-b", values);
    assert_eq!(
        batch, again,
        "a new attachment must not replace historical identities"
    );
    assert!(
        events.is_empty(),
        "load must not invent live turn or completion events"
    );
    let messages = messages(&batch);
    assert_eq!(messages.len(), 6);
    assert_eq!(
        messages[0].blocks,
        vec![ContentBlock::Text("hello world".into())]
    );
    assert_eq!(
        messages[1].blocks,
        vec![ContentBlock::Text("distinct user".into())]
    );
    assert_eq!(
        messages[2].blocks,
        vec![ContentBlock::Text("before".into())]
    );
    assert!(matches!(
        messages[3].blocks[0],
        ContentBlock::ToolCall { .. }
    ));
    assert_eq!(messages[4].role, MessageRole::ToolResult);
    assert_eq!(messages[4].state, Some(ActivityState::Succeeded));
    assert_eq!(messages[5].blocks, vec![ContentBlock::Text("after".into())]);
    assert_eq!(messages[2].state, None);
    assert_eq!(messages[5].state, None);
    assert_eq!(messages[0].raw.value().as_array().unwrap().len(), 2);
    for (index, entry) in batch.entries.iter().enumerate() {
        assert_eq!(
            entry.meta.parent_id,
            index
                .checked_sub(1)
                .and_then(|previous| batch.entries[previous].meta.id.clone())
        );
    }
    assert_eq!(batch.leaf_id, batch.entries.last().unwrap().meta.id);
    let retained = crate::history::retained(
        &batch
            .entries
            .iter()
            .map(|entry| entry.meta.clone())
            .collect::<Vec<_>>(),
        batch.leaf_id.clone(),
    )
    .unwrap();
    assert_eq!(
        retained, batch,
        "detached queries retain all normalized tool/message facts"
    );
}

#[test]
fn incomplete_tools_keep_observed_state_and_late_completion_keeps_the_same_join() {
    let (mut projection, batch, events) = project(
        "live-attachment",
        vec![
            text("user_message_chunk", "read this"),
            json!({"sessionUpdate":"tool_call","toolCallId":"pending","title":"Read","kind":"read","status":"in_progress","rawInput":{"path":"a"}}),
            json!({"sessionUpdate":"tool_call_update","toolCallId":"pending","content":[{"type":"content","content":{"type":"text","text":"partial"}}]}),
        ],
    );
    assert!(events.is_empty());
    let old = batch.entries.iter().find(|entry| matches!(&entry.kind, SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult)).unwrap();
    let SessionEntryKind::Message(message) = &old.kind else {
        unreachable!()
    };
    assert_eq!(message.state, Some(ActivityState::Running));
    assert_eq!(
        message.result_presentation.as_ref().unwrap().state,
        Some(ActivityState::Running)
    );
    assert_eq!(message.blocks, vec![ContentBlock::Text("partial".into())]);
    let late = updates(vec![
        json!({"sessionUpdate":"tool_call_update","toolCallId":"pending","status":"failed"}),
    ])
    .remove(0);
    let events = projection.notification(&late).unwrap();
    let result = events.iter().find_map(|event| match event {
        SessionEvent::EntryAppended { entry } if matches!(&entry.kind, SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult) => Some(entry),
        _ => None,
    }).unwrap();
    assert_eq!(
        result.meta.id, old.meta.id,
        "late facts update the original historical join"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        SessionEvent::ToolEnd {
            state: ActivityState::Failed,
            ..
        }
    )));
    let orphan = updates(vec![
        json!({"sessionUpdate":"tool_call_update","toolCallId":"absent","status":"completed"}),
    ])
    .remove(0);
    assert_eq!(
        projection.notification(&orphan).unwrap_err(),
        StreamError::OrphanTool
    );
}

#[test]
fn imported_completed_tools_accept_late_evidence_without_ending_a_live_prompt() {
    let (mut projection, batch, _) = project(
        "attachment",
        vec![
            text("user_message_chunk", "read"),
            json!({"sessionUpdate":"tool_call","toolCallId":"complete","title":"Read","kind":"read","status":"completed","rawOutput":"initial"}),
        ],
    );
    let original = batch.entries.iter().find(|entry| matches!(&entry.kind, SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult)).unwrap();
    projection
        .begin_prompt(
            77,
            &[acp::ContentBlock::Text(acp::TextContent::new("new input"))],
        )
        .unwrap();
    let late = updates(vec![json!({"sessionUpdate":"tool_call_update","toolCallId":"complete","status":"completed","rawOutput":"late evidence"})]).remove(0);
    let events = projection
        .notification(&late)
        .expect("exact imported provenance permits a late snapshot");
    let result = events.iter().find_map(|event| match event {
        SessionEvent::EntryAppended { entry } if matches!(&entry.kind, SessionEntryKind::Message(message) if message.role == MessageRole::ToolResult) => Some(entry),
        _ => None,
    }).unwrap();
    assert_eq!(result.meta.id, original.meta.id);
    let SessionEntryKind::Message(message) = &result.kind else {
        unreachable!()
    };
    assert_eq!(message.state, Some(ActivityState::Succeeded));
    assert!(
        message.blocks.iter().any(
            |block| matches!(block, ContentBlock::Text(text) if text.contains("late evidence"))
        )
    );
    assert!(
        projection
            .turn
            .as_ref()
            .is_some_and(|turn| turn.receipt == 77)
    );
    assert!(!events.iter().any(|event| matches!(
        event,
        SessionEvent::AgentSettled | SessionEvent::TurnEnd { .. }
    )));
    let orphan = updates(vec![
        json!({"sessionUpdate":"tool_call_update","toolCallId":"foreign","status":"completed"}),
    ])
    .remove(0);
    assert_eq!(
        projection.notification(&orphan).unwrap_err(),
        StreamError::OrphanTool
    );
}

#[test]
fn explicit_source_ids_do_not_alias_or_move_when_earlier_turns_are_omitted() {
    let identified = |kind: &str, value: &str, id: &str| {
        let mut update = text(kind, value);
        update["messageId"] = json!(id);
        update
    };
    let tail = vec![
        identified("user_message_chunk", "second", "user-b"),
        identified("agent_message_chunk", "answer", "assistant-b"),
        json!({"sessionUpdate":"tool_call","toolCallId":"stable-read","title":"Read","kind":"read","status":"completed"}),
    ];
    let mut all = vec![
        identified("user_message_chunk", "first", "user-a"),
        identified("agent_message_chunk", "earlier", "assistant-a"),
    ];
    all.extend(tail.clone());
    let (_, full, _) = project("first-attachment", all);
    let (_, truncated, _) = project("second-attachment", tail);
    for entry in &truncated.entries {
        let corresponding = full
            .entries
            .iter()
            .find(|old| old.meta.id == entry.meta.id)
            .expect("identity must come from the source, not replay position");
        assert_eq!(entry.kind, corresponding.kind);
    }
}

#[test]
fn detached_continuations_accumulate_earlier_messages_and_repeated_new_snapshots() {
    let mut earlier = text("agent_message_chunk", "earlier");
    earlier["messageId"] = json!("first");
    let mut later = text("agent_message_chunk", "later");
    later["messageId"] = json!("second");
    let (mut projection, batch, _) = project(
        "attachment",
        vec![
            text("user_message_chunk", "one"),
            earlier,
            text("user_message_chunk", "two"),
            later,
        ],
    );
    let mut continuation = text("agent_message_chunk", " suffix");
    continuation["messageId"] = json!("first");
    let event = projection
        .notification(&updates(vec![continuation.clone()]).remove(0))
        .unwrap();
    let entry = event
        .iter()
        .find_map(|event| match event {
            SessionEvent::EntryAppended { entry } => Some(entry),
            _ => None,
        })
        .unwrap();
    let SessionEntryKind::Message(message) = &entry.kind else {
        unreachable!()
    };
    assert_eq!(
        message.blocks,
        vec![ContentBlock::Text("earlier suffix".into())]
    );
    assert_eq!(entry.meta.parent_id, batch.entries[1].meta.parent_id);
    assert!(!event.iter().any(|event| matches!(
        event,
        SessionEvent::AgentStart
            | SessionEvent::AgentSettled
            | SessionEvent::TurnStart
            | SessionEvent::TurnEnd { .. }
    )));
    let mut new = text("agent_message_chunk", "new");
    new["messageId"] = json!("third");
    let first = projection
        .notification(&updates(vec![new.clone()]).remove(0))
        .unwrap();
    new["content"]["text"] = json!(" tail");
    let second = projection
        .notification(&updates(vec![new]).remove(0))
        .unwrap();
    let entry = |events: Vec<SessionEvent>| {
        events
            .into_iter()
            .find_map(|event| match event {
                SessionEvent::EntryAppended { entry } => Some(entry),
                _ => None,
            })
            .unwrap()
    };
    let first = entry(first);
    let second = entry(second);
    assert_eq!(first.meta.id, second.meta.id);
    assert_eq!(
        first.meta.parent_id, second.meta.parent_id,
        "a snapshot must not parent itself"
    );
    assert_eq!(projection.parent, first.meta.id);
    let live = projection
        .begin_prompt(1, &[acp::ContentBlock::Text(acp::TextContent::new("live"))])
        .unwrap();
    assert!(
        live.iter()
            .any(|event| matches!(event, SessionEvent::AgentStart))
    );
    let late = entry(
        projection
            .notification(&updates(vec![continuation]).remove(0))
            .unwrap(),
    );
    assert_eq!(late.meta.id, batch.entries[1].meta.id);
    let SessionEntryKind::Message(message) = &late.kind else {
        unreachable!()
    };
    assert_eq!(
        message.blocks,
        vec![ContentBlock::Text("earlier suffix suffix".into())]
    );
    assert!(
        projection
            .turn
            .as_ref()
            .is_some_and(|turn| turn.receipt == 1),
        "detached source facts cannot settle or replace the live input"
    );
}

#[test]
fn plans_and_absolute_usage_are_retained_without_prompt_outcomes() {
    let (_, batch, events) = project(
        "attachment",
        vec![
            text("user_message_chunk", "plan"),
            json!({"sessionUpdate":"plan","entries":[{"content":"Inspect","priority":"medium","status":"in_progress"}]}),
            json!({"sessionUpdate":"usage_update","used":42,"size":1000}),
        ],
    );
    assert_eq!(batch.usage.as_ref().unwrap().context_tokens, Some(42));
    assert_eq!(
        batch.usage.as_ref().unwrap().counters_available,
        Some(false)
    );
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        StreamEvent::Session(SessionEvent::PlanUpdated(_))
    ));
    assert_eq!(batch.entries.len(), 1);
}

#[test]
fn large_aggregate_replay_is_lossless_and_foreign_replay_is_refused() {
    let mut projection = StreamProjection::new(acp::SessionId::new("native"), "attachment".into());
    let huge = (0..24)
        .map(|_| text("user_message_chunk", &"x".repeat(128 * 1024)))
        .collect();
    let (batch, _) = projection
        .replay(updates(huge), "authority".into())
        .unwrap();
    assert_eq!(batch.entries.len(), 1);
    let message = messages(&batch)[0];
    assert_eq!(
        message.blocks,
        vec![ContentBlock::Text("x".repeat(24 * 128 * 1024))]
    );
    assert_eq!(message.raw.value().as_array().unwrap().len(), 24);
    let mut foreign = updates(vec![text("user_message_chunk", "foreign")]);
    foreign[0].session_id = acp::SessionId::new("other");
    assert_eq!(
        projection.replay(foreign, "authority".into()).unwrap_err(),
        StreamError::ForeignSession
    );
}

#[test]
fn reused_message_id_across_replayed_turns_preserves_both_entries() {
    let mut first = text("agent_message_chunk", "first answer");
    first["messageId"] = json!("same-id");
    let mut second = text("agent_message_chunk", "second answer");
    second["messageId"] = json!("same-id");
    let (_, batch, _) = project(
        "attachment",
        vec![
            text("user_message_chunk", "one"),
            first,
            text("user_message_chunk", "two"),
            second,
        ],
    );
    let assistant: Vec<_> = messages(&batch)
        .iter()
        .filter(|message| message.role == MessageRole::Assistant)
        .map(|message| message.blocks.clone())
        .collect();
    assert_eq!(
        assistant,
        vec![
            vec![ContentBlock::Text("first answer".into())],
            vec![ContentBlock::Text("second answer".into())],
        ]
    );
}

#[test]
fn reused_tool_call_id_across_replayed_turns_preserves_both_entries() {
    let (_, batch, _) = project(
        "attachment",
        vec![
            text("user_message_chunk", "turn 1"),
            json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"First","kind":"read","status":"completed","rawOutput":"out-1"}),
            text("user_message_chunk", "turn 2"),
            json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Second","kind":"read","status":"completed","rawOutput":"out-2"}),
        ],
    );
    let msgs = messages(&batch);
    let tool_calls: Vec<_> = msgs
        .iter()
        .filter(|msg| {
            msg.role == MessageRole::Assistant
                && matches!(msg.blocks.as_slice(), [ContentBlock::ToolCall { .. }])
        })
        .collect();
    let tool_results: Vec<_> = msgs
        .iter()
        .filter(|msg| msg.role == MessageRole::ToolResult)
        .collect();
    assert_eq!(tool_calls.len(), 2);
    assert_eq!(tool_results.len(), 2);
    assert_ne!(tool_results[0].tool_call_id, tool_results[1].tool_call_id);
    assert_eq!(
        tool_results[0].blocks,
        vec![ContentBlock::Text("out-1".into())]
    );
    assert_eq!(
        tool_results[1].blocks,
        vec![ContentBlock::Text("out-2".into())]
    );
}

#[test]
fn live_turn_reusing_ended_imported_tool_id_creates_fresh_live_tool() {
    let (mut projection, batch, _) = project(
        "attachment",
        vec![
            text("user_message_chunk", "imported"),
            json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"Old","kind":"read","status":"completed","rawOutput":"old-out"}),
        ],
    );
    let imported_tool_id = batch
        .entries
        .iter()
        .find_map(|entry| match &entry.kind {
            SessionEntryKind::Message(msg) if msg.role == MessageRole::ToolResult => {
                msg.tool_call_id.clone()
            }
            _ => None,
        })
        .unwrap();

    projection
        .begin_prompt(1, &[acp::ContentBlock::Text(acp::TextContent::new("live"))])
        .unwrap();

    let live_start = updates(vec![
        json!({"sessionUpdate":"tool_call","toolCallId":"call_1","title":"New","kind":"read","status":"in_progress"}),
    ])
    .remove(0);
    let start_events = projection.notification(&live_start).unwrap();
    let live_tool_id = start_events
        .iter()
        .find_map(|event| match event {
            SessionEvent::ToolStart { tool_call_id, .. } => Some(tool_call_id.clone()),
            _ => None,
        })
        .expect("live turn must emit a fresh ToolStart when reusing an ended imported tool ID");
    assert_ne!(live_tool_id, imported_tool_id);

    let live_end = updates(vec![
        json!({"sessionUpdate":"tool_call_update","toolCallId":"call_1","status":"completed","rawOutput":"new-out"}),
    ])
    .remove(0);
    let end_events = projection.notification(&live_end).unwrap();
    assert!(end_events.iter().any(|event| matches!(
        event,
        SessionEvent::ToolEnd {
            tool_call_id,
            state: ActivityState::Succeeded,
            ..
        } if tool_call_id == &live_tool_id
    )));
}
