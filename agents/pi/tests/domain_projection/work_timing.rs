use std::time::Instant;

use octarium_domain::session::{
    conversation::{HistoryApplyMode, TimelineItem},
    projection::ConversationState,
};
use octarium_pi::{
    history::entry::decode_history_batch,
    protocol::{PiEvent, normalize_message},
};
use serde_json::json;

#[test]
fn measured_work_boundaries_survive_full_incremental_and_repeated_history_replay() {
    use std::time::Duration;
    let mut state = ConversationState::default();
    let start = Instant::now();
    let first = json!({"role":"assistant","content":"first response","timestamp":1});
    let second = json!({"role":"assistant","content":"second response","timestamp":2});
    state.start_work(start);
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(first.clone()),
    });
    state.finish_work(start + Duration::from_secs(1742));
    state.start_work(start + Duration::from_secs(1800));
    state.apply(PiEvent::MessageEnd {
        message: normalize_message(second.clone()),
    });
    state.finish_work(start + Duration::from_secs(1805));
    for mode in [
        HistoryApplyMode::Full,
        HistoryApplyMode::Incremental,
        HistoryApplyMode::Full,
    ] {
        state.apply_history_batch(
            decode_history_batch(json!({"leafId":"two", "entries":[
                {"type":"message","id":"one","message":first},
                {"type":"message","id":"two","message":second}
            ]})),
            mode,
        );
        assert_eq!(state.timeline.len(), 4);
        assert!(matches!(state.timeline[0], TimelineItem::HistoryMessage(_)));
        assert_eq!(
            state.timeline[1],
            TimelineItem::WorkDuration(Duration::from_secs(1742))
        );
        assert!(matches!(state.timeline[2], TimelineItem::HistoryMessage(_)));
        assert_eq!(
            state.timeline[3],
            TimelineItem::WorkDuration(Duration::from_secs(5))
        );
    }
}

#[test]
fn saved_history_does_not_fabricate_work_time_or_restart_an_active_clock() {
    let mut state = ConversationState::default();
    let start = Instant::now();
    state.start_work(start);
    state.apply_history_batch(decode_history_batch(json!({"entries":[
        {"type":"message","id":"one","timestamp":"2025-01-01T00:00:00Z","message":{"role":"assistant","content":"old response"}}
    ]})), HistoryApplyMode::Full);
    assert_eq!(state.work_started_at, Some(start));
    assert_eq!(state.timeline.len(), 1);
    assert!(matches!(state.timeline[0], TimelineItem::HistoryMessage(_)));
}

#[test]
fn idle_state_requires_no_active_or_queued_work() {
    let mut state = ConversationState::default();
    assert!(state.is_idle());

    state.apply(PiEvent::ToolStart {
        tool_call_id: "call-1".into(),
        tool_name: "bash".into(),
        args: json!({"command":"pwd"}),
    });
    assert!(!state.is_idle());

    state.apply(PiEvent::ToolEnd {
        tool_call_id: "call-1".into(),
        tool_name: "bash".into(),
        result: json!({"content":"done"}),
        is_error: false,
        execution_duration: None,
    });
    assert!(state.is_idle());

    state.apply(PiEvent::QueueUpdate {
        steering: vec!["next".into()],
        follow_up: Vec::new(),
    });
    assert!(!state.is_idle());
}

#[test]
fn queued_messages_block_archive_even_when_runtime_state_is_idle() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::QueueUpdate {
        steering: vec!["queued".into()],
        follow_up: Vec::new(),
    });
    assert!(state.blocks_archive());
}

#[test]
fn work_duration_precedes_post_agent_end_appended_user_and_follows_settled_short_end() {
    use std::time::Duration;

    use octarium_domain::session::{
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{ContentBlock, MessageRole},
    };

    let start = Instant::now();
    let mut state = ConversationState::default();
    let mut user_one =
        normalize_message(json!({"role":"user","content":"first prompt","timestamp":1}));
    user_one.source_entry_id = Some("u1".into());
    let mut reply_one = octarium_domain::session::message::NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("full first reply".into())],
        json!({"role":"assistant","content":"full first reply","timestamp":2}),
    );
    reply_one.producer_message_id = Some("a1-producer".into());

    state.start_work(start);
    state.apply(PiEvent::MessageEnd {
        message: user_one.clone(),
    });
    // Start a preview with a longer text, then end with a truncated body so
    // `retain_short_end` withholds it until the history receipt arrives.
    let mut preview = octarium_domain::session::message::NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("full first reply".into())],
        json!({}),
    );
    preview.producer_message_id = Some("a1-producer".into());
    state.apply(PiEvent::MessageStart { message: preview });
    let mut short_end = octarium_domain::session::message::NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("full".into())],
        json!({}),
    );
    short_end.producer_message_id = Some("a1-producer".into());
    state.apply(PiEvent::MessageEnd { message: short_end });
    state.apply(PiEvent::AgentEnd { will_retry: false });

    // A queued/steering prompt appended via EntryAppended after AgentEnd must
    // follow the finished duration rather than pulling it past the prompt.
    let mut user_two =
        normalize_message(json!({"role":"user","content":"steered prompt","timestamp":3}));
    user_two.source_entry_id = Some("u2".into());
    state.apply_appended_entry(SessionEntry {
        meta: EntryMeta::new(Some("u2".into()), Some("a1".into()), None, json!({})),
        kind: SessionEntryKind::Message(user_two.clone()),
    });
    state.finish_work(start + Duration::from_secs(45));

    // When history settles the truncated preview, WorkDuration must advance past
    // the settled assistant reply and remain before the post-AgentEnd user.
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![
                SessionEntry {
                    meta: EntryMeta::new(Some("u1".into()), None, None, json!({})),
                    kind: SessionEntryKind::Message(user_one),
                },
                SessionEntry {
                    meta: EntryMeta::new(Some("a1".into()), Some("u1".into()), None, json!({})),
                    kind: SessionEntryKind::Message(reply_one),
                },
                SessionEntry {
                    meta: EntryMeta::new(Some("u2".into()), Some("a1".into()), None, json!({})),
                    kind: SessionEntryKind::Message(user_two),
                },
            ],
            leaf_id: Some("u2".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );

    let summary: Vec<String> = state
        .timeline
        .iter()
        .map(|item| match item {
            TimelineItem::HistoryMessage(m) | TimelineItem::Message(m) => {
                let text = m
                    .blocks
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text(text) => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("");
                format!("{:?}:{text}", m.role)
            }
            TimelineItem::WorkDuration(d) => format!("worked:{}s", d.as_secs()),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            "User:first prompt",
            "Assistant:full first reply",
            "worked:45s",
            "User:steered prompt",
        ]
    );
}

#[test]
fn work_duration_survives_anchor_history_entry_update() {
    use std::time::Duration;

    use octarium_domain::session::{
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{ContentBlock, MessageRole, NormalizedMessage},
    };

    let start = Instant::now();
    let mut state = ConversationState::default();
    let mut reply = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("initial".into())],
        json!({"id":"a1","v":1}),
    );
    reply.source_entry_id = Some("a1".into());
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![SessionEntry {
                meta: EntryMeta::new(Some("a1".into()), None, None, json!({})),
                kind: SessionEntryKind::Message(reply),
            }],
            leaf_id: Some("a1".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    state.start_work(start);
    state.finish_work(start + Duration::from_secs(12));

    let mut updated = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("updated".into())],
        json!({"id":"a1","v":2}),
    );
    updated.source_entry_id = Some("a1".into());
    assert!(state.apply_history_entry_update(SessionEntry {
        meta: EntryMeta::new(Some("a1".into()), None, None, json!({"v":2})),
        kind: SessionEntryKind::Message(updated),
    }));
    assert_eq!(
        state.timeline.last(),
        Some(&TimelineItem::WorkDuration(Duration::from_secs(12)))
    );
}
