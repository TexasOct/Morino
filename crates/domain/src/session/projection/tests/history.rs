use std::sync::Arc;

use serde_json::{Value, json};

use crate::session::{
    activity::ActivityState,
    conversation::{HistoryApplyMode, TimelineItem},
    event::SessionEvent,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
    projection::{ConversationSnapshot, ConversationState, stream_blocks::StreamingBlock},
    usage::{TokenUsage, UsageObservation, UsageSnapshot},
};

fn entry(text: &str) -> SessionEntry {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        json!({"source": text}),
    );
    message.source_entry_id = Some("assistant".into());
    message.producer_message_id = Some("source-assistant".into());
    SessionEntry {
        meta: EntryMeta::new(Some("assistant".into()), None, None, json!({"text": text})),
        kind: SessionEntryKind::Message(message),
    }
}
fn batch(entries: Vec<SessionEntry>) -> HistoryBatch {
    HistoryBatch {
        leaf_id: entries.last().and_then(|entry| entry.meta.id.clone()),
        entries,
        usage: None,
        hooks: Vec::new(),
        hook_retention: None,
    }
}
fn message(state: &ConversationState) -> &NormalizedMessage {
    assert_eq!(state.timeline.len(), 1);
    match &state.timeline[0] {
        TimelineItem::HistoryMessage(message) => message,
        item => panic!("expected retained message, got {item:?}"),
    }
}
fn adopt(state: &ConversationState) -> ConversationState {
    let mut adopted = ConversationState::default();
    adopted.replace_observation(ConversationSnapshot::from(state));
    adopted
}

#[test]
fn hidden_history_snapshots_share_payloads_across_append_and_reset() {
    fn hidden(id: &str) -> SessionEntry {
        SessionEntry {
            meta: EntryMeta::new(
                Some(id.into()),
                None,
                None,
                json!({"opaque": {"id": id, "values": [1, 2, 3]}}),
            ),
            kind: SessionEntryKind::ContextMetadata,
        }
    }

    let mut state = ConversationState::default();
    let first = hidden("first");
    let mut second = hidden("second");
    second.meta.parent_id = first.meta.id.clone();
    let first_raw = first.meta.raw.clone();
    let second_raw = second.meta.raw.clone();
    state.apply_history_batch(batch(vec![first]), HistoryApplyMode::Full);
    let before = ConversationSnapshot::from(&state);
    assert!(before.hidden_history_entries[0].ptr_eq(&first_raw));
    assert!(before.history_entries[0].raw.ptr_eq(&first_raw));
    assert!(Arc::ptr_eq(
        &before.hidden_history_entries,
        &ConversationSnapshot::from(&state).hidden_history_entries,
    ));

    state.apply_history_batch(batch(vec![second]), HistoryApplyMode::Incremental);
    let after = ConversationSnapshot::from(&state);
    assert_eq!(before.hidden_history_entries.len(), 1);
    assert_eq!(after.hidden_history_entries.len(), 2);
    assert!(before.hidden_history_entries[0].ptr_eq(&after.hidden_history_entries[0]));
    assert!(after.hidden_history_entries[1].ptr_eq(&second_raw));

    state.apply_history_batch(batch(Vec::new()), HistoryApplyMode::Full);
    assert!(state.hidden_history_entries.is_empty());
    assert_eq!(after.hidden_history_entries.len(), 2);
}

#[test]
fn replacement_before_bootstrap_survives_omitted_and_stale_reads_without_inserting_rows() {
    let mut state = ConversationState::default();
    assert!(state.apply_history_entry_update(entry("latest")));
    assert!(state.timeline.is_empty());
    assert!(state.history_entries.is_empty());
    assert!(state.last_entry_id.is_none());
    assert!(state.leaf_id.is_none());
    let mut state = adopt(&state);
    state.apply_history_batch(batch(Vec::new()), HistoryApplyMode::Full);
    assert!(
        state.timeline.is_empty(),
        "an update cannot invent an absent base entry"
    );
    assert_eq!(state.pending_history_updates.len(), 1);
    let mut state = adopt(&state);
    state.apply_history_batch(batch(vec![entry("original")]), HistoryApplyMode::Full);
    assert_eq!(
        message(&state).blocks,
        vec![ContentBlock::Text("latest".into())]
    );
    assert_eq!(state.last_entry_id.as_deref(), Some("assistant"));
    assert_eq!(state.leaf_id.as_deref(), Some("assistant"));
    assert_eq!(state.history_entries.len(), 1);
    assert_eq!(state.pending_history_updates.len(), 1);
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        state.apply_history_batch(batch(vec![entry("original")]), mode);
        assert_eq!(
            message(&state).blocks,
            vec![ContentBlock::Text("latest".into())]
        );
        assert_eq!(state.history_entries.len(), 1);
    }
    state.apply_history_batch(batch(vec![entry("latest")]), HistoryApplyMode::Full);
    assert!(
        state.pending_history_updates.is_empty(),
        "only exact confirmation retires the observation"
    );
    assert_eq!(
        message(&state).blocks,
        vec![ContentBlock::Text("latest".into())]
    );
}

#[test]
fn replacement_keeps_source_identity_cursor_and_parent_and_rejects_incompatible_evidence() {
    let mut state = ConversationState::default();
    state.apply_history_batch(batch(vec![entry("original")]), HistoryApplyMode::Full);
    let cursor = state.last_entry_id.clone();
    let leaf = state.leaf_id.clone();
    assert!(state.apply_history_entry_update(entry("latest")));
    assert!(
        !state.apply_history_entry_update(entry("latest")),
        "identical observation is idempotent"
    );
    for changed in ["parent", "producer", "role", "source", "tool"] {
        let mut incompatible = entry("incorrect");
        let SessionEntryKind::Message(message) = &mut incompatible.kind else {
            unreachable!()
        };
        match changed {
            "parent" => incompatible.meta.parent_id = Some("foreign".into()),
            "producer" => message.producer_message_id = Some("foreign".into()),
            "role" => message.role = MessageRole::User,
            "source" => message.source_entry_id = Some("foreign".into()),
            "tool" => message.tool_call_id = Some("foreign".into()),
            _ => unreachable!(),
        }
        assert!(!state.apply_history_entry_update(incompatible), "{changed}");
    }
    assert_eq!(
        message(&state).blocks,
        vec![ContentBlock::Text("latest".into())]
    );
    assert_eq!(state.last_entry_id, cursor);
    assert_eq!(state.leaf_id, leaf);
    assert_eq!(state.history_entries.len(), 1);
}

#[test]
fn provisional_appended_entry_updates_in_place_and_prunes_live_end_duplicate() {
    let mut state = ConversationState::default();
    let mut live_preview = stream_message("prod-1", "first thought");
    state.apply(SessionEvent::MessageStart {
        message: live_preview.clone(),
    });
    live_preview.source_entry_id = Some("entry-1".into());
    live_preview.state = None;
    let provisional = SessionEntry {
        meta: EntryMeta::new(Some("entry-1".into()), None, None, json!({"v": 1})),
        kind: SessionEntryKind::Message(live_preview.clone()),
    };
    state.apply_appended_entry(provisional);

    let mut tool_msg = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::ToolCall {
            id: "t1".into(),
            name: "read_file".into(),
            arguments: json!({}).into(),
            argument_buffer: String::new(),
        }],
        json!({"tool": "t1"}),
    );
    tool_msg.source_entry_id = Some("tool-1".into());
    tool_msg.state = Some(ActivityState::Succeeded);
    state.apply_appended_entry(SessionEntry {
        meta: EntryMeta::new(
            Some("tool-1".into()),
            Some("entry-1".into()),
            None,
            json!({"tool": "t1"}),
        ),
        kind: SessionEntryKind::Message(tool_msg),
    });

    let mut ended = stream_message("prod-1", "first thought");
    ended.state = Some(ActivityState::Succeeded);
    state.apply(SessionEvent::MessageEnd {
        message: ended.clone(),
    });
    ended.source_entry_id = Some("entry-1".into());
    let settled = SessionEntry {
        meta: EntryMeta::new(Some("entry-1".into()), None, None, json!({"v": 2})),
        kind: SessionEntryKind::Message(ended),
    };
    state.apply_appended_entry(settled);

    let rows: Vec<_> = state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::HistoryMessage(m) | TimelineItem::Message(m) => {
                Some((m.source_entry_id.as_deref(), m.state))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        rows,
        vec![
            (Some("entry-1"), Some(ActivityState::Succeeded)),
            (Some("tool-1"), Some(ActivityState::Succeeded)),
        ]
    );
    assert_eq!(state.timeline.len(), state.timeline_sequences.len());
}

#[test]
fn prebootstrap_replacement_budget_refuses_oversized_evidence_without_rows() {
    let mut state = ConversationState::default();
    assert!(!state.apply_history_entry_update(entry(&"x".repeat(8 * 1024 * 1024))));
    assert!(state.pending_history_updates.is_empty());
    assert!(state.timeline.is_empty());
}

fn stream_message(id: &str, text: &str) -> NormalizedMessage {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Thinking(text.into())],
        json!({"producer":id}),
    );
    message.producer_message_id = Some(id.into());
    message
}
fn anonymous_message(text: &str) -> NormalizedMessage {
    NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        json!({"text":text}),
    )
}

#[test]
fn switched_anonymous_preview_keeps_blocks_as_interrupted_display_evidence() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart {
        message: anonymous_message("first"),
    });
    let first = state
        .streaming
        .as_ref()
        .unwrap()
        .message
        .as_ref()
        .unwrap()
        .observation_sequence
        .unwrap();
    let first_block = state
        .streaming
        .as_ref()
        .unwrap()
        .message
        .as_ref()
        .unwrap()
        .block_sequences[&0];
    state.apply(SessionEvent::MessageUpdate {
        delta: MessageDelta::Thinking {
            index: 3,
            delta: "tail".into(),
        },
    });
    let tail_block = state
        .streaming
        .as_ref()
        .unwrap()
        .message
        .as_ref()
        .unwrap()
        .block_sequences[&3];
    state.apply(SessionEvent::MessageStart {
        message: anonymous_message("second"),
    });
    let second = state
        .streaming
        .as_ref()
        .unwrap()
        .message
        .as_ref()
        .unwrap()
        .observation_sequence
        .unwrap();
    assert_ne!(first, second);
    assert!(state.streaming.as_ref().unwrap().blocks.contains_key(&0));
    assert_eq!(state.suspended_streams.len(), 1);
    let old = &state.suspended_streams[0];
    assert!(old.closed);
    assert_eq!(old.state, Some(ActivityState::Interrupted));
    assert!(matches!(old.blocks.get(&0), Some(StreamingBlock::Text(text)) if text == "first"));
    assert!(matches!(old.blocks.get(&3), Some(StreamingBlock::Thinking(text)) if text == "tail"));
    let metadata = old.message.as_ref().unwrap();
    assert!(metadata.producer_message_id.is_none());
    assert_eq!(metadata.observation_sequence, Some(first));
    assert_eq!(metadata.block_sequences[&0], first_block);
    assert_eq!(metadata.block_sequences[&3], tail_block);

    state.apply(SessionEvent::MessageEnd {
        message: anonymous_message("second final"),
    });
    assert!(state.streaming.is_none());
    assert_eq!(
        state.suspended_streams.len(),
        1,
        "ending the current anonymous slot cannot reclaim the switched anonymous preview"
    );
    assert!(state.suspended_streams[0].closed);
    assert_eq!(
        state.suspended_streams[0].state,
        Some(ActivityState::Interrupted)
    );
    let TimelineItem::Message(second_final) = &state.timeline[0] else {
        panic!("message")
    };
    assert_eq!(second_final.observation_sequence, Some(second));
    assert_ne!(second_final.observation_sequence, Some(first));
}

#[test]
fn anonymous_metadata_without_blocks_is_dropped_on_switch() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart {
        message: NormalizedMessage::new(MessageRole::Assistant, vec![], Value::Null),
    });
    state.apply(SessionEvent::MessageStart {
        message: anonymous_message("next"),
    });
    assert!(state.suspended_streams.is_empty());
}

#[test]
fn whitespace_producer_stays_anonymous_and_never_resumes() {
    let mut state = ConversationState::default();
    let mut first = anonymous_message("first");
    first.producer_message_id = Some("   ".into());
    state.apply(SessionEvent::MessageStart {
        message: first.clone(),
    });
    let first_sequence = state
        .streaming
        .as_ref()
        .unwrap()
        .message
        .as_ref()
        .unwrap()
        .observation_sequence
        .unwrap();
    state.apply(SessionEvent::MessageStart {
        message: anonymous_message("second"),
    });
    let old = &state.suspended_streams[0];
    assert!(old.closed);
    assert_eq!(old.state, Some(ActivityState::Interrupted));
    assert_eq!(
        old.message.as_ref().unwrap().producer_message_id.as_deref(),
        Some("   "),
        "retention cannot invent or erase producer provenance"
    );

    state.apply(SessionEvent::MessageStart { message: first });
    let current = state.streaming.as_ref().unwrap();
    assert!(!current.closed);
    assert_eq!(current.blocks.len(), 1);
    assert!(matches!(current.blocks.get(&0), Some(StreamingBlock::Text(text)) if text == "first"));
    assert!(
        current
            .message
            .as_ref()
            .unwrap()
            .observation_sequence
            .unwrap()
            > first_sequence,
        "equal text and producer whitespace cannot resume the switched draft"
    );
}

#[test]
fn adopted_snapshot_and_full_history_keep_switched_anonymous_preview() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart {
        message: anonymous_message("first"),
    });
    let first = state
        .streaming
        .as_ref()
        .unwrap()
        .message
        .as_ref()
        .unwrap()
        .observation_sequence
        .unwrap();
    state.apply(SessionEvent::MessageStart {
        message: anonymous_message("second"),
    });
    let mut adopted = adopt(&state);
    assert_eq!(adopted.suspended_streams.len(), 1);
    adopted.apply_history_batch(batch(vec![entry("saved")]), HistoryApplyMode::Full);
    assert_eq!(adopted.suspended_streams.len(), 1);
    let old = &adopted.suspended_streams[0];
    assert!(old.closed);
    assert_eq!(old.state, Some(ActivityState::Interrupted));
    assert_eq!(
        old.message.as_ref().unwrap().observation_sequence,
        Some(first)
    );
    assert!(matches!(old.blocks.get(&0), Some(StreamingBlock::Text(text)) if text == "first"));
}

#[test]
fn suspended_completion_keeps_other_active_preview_and_original_positions() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart {
        message: stream_message("a", "first"),
    });
    let a = state
        .streaming
        .as_ref()
        .unwrap()
        .message
        .as_ref()
        .unwrap()
        .block_sequences[&0];
    state.apply(SessionEvent::ToolStart {
        tool_call_id: "tool".into(),
        tool_name: "read".into(),
        args: json!({}),
    });
    let tool = state.activities["tool"].start_sequence.unwrap();
    state.apply(SessionEvent::MessageStart {
        message: stream_message("b", "second"),
    });
    let b = state
        .streaming
        .as_ref()
        .unwrap()
        .message
        .as_ref()
        .unwrap()
        .block_sequences[&0];
    assert!(a < tool && tool < b);
    assert_eq!(state.suspended_streams.len(), 1);
    state.apply(SessionEvent::MessageEnd {
        message: stream_message("a", "final first"),
    });
    assert_eq!(
        state
            .streaming
            .as_ref()
            .unwrap()
            .message
            .as_ref()
            .unwrap()
            .producer_message_id
            .as_deref(),
        Some("b")
    );
    assert!(state.suspended_streams.is_empty());
    let TimelineItem::Message(final_a) = &state.timeline[0] else {
        panic!("message")
    };
    assert_eq!(final_a.block_sequences[&0], a);
    assert_eq!(state.timeline_sequences.len(), state.timeline.len());
    state.apply(SessionEvent::MessageEnd {
        message: stream_message("b", "final second"),
    });
    assert!(state.streaming.is_none());
    let mut observer = ConversationState::default();
    observer.replace_observation(ConversationSnapshot::from(&state));
    observer.apply(SessionEvent::ToolStart {
        tool_call_id: "later".into(),
        tool_name: "read".into(),
        args: json!({}),
    });
    assert!(observer.activities["later"].start_sequence.unwrap() > b);
}

#[test]
fn metadata_only_resume_preserves_sparse_source_but_retirement_prevents_reuse() {
    let mut state = ConversationState::default();
    let mut a = stream_message("a", "");
    a.blocks.clear();
    state.apply(SessionEvent::MessageStart { message: a.clone() });
    state.apply(SessionEvent::MessageUpdate {
        delta: MessageDelta::Thinking {
            index: 7,
            delta: "partial".into(),
        },
    });
    let position = state
        .streaming
        .as_ref()
        .unwrap()
        .message
        .as_ref()
        .unwrap()
        .block_sequences[&7];
    state.apply(SessionEvent::MessageStart {
        message: stream_message("b", "other"),
    });
    state.apply(SessionEvent::MessageStart { message: a.clone() });
    let draft = state.streaming.as_ref().unwrap();
    assert!(matches!(&draft.blocks[&7], StreamingBlock::Thinking(text) if text == "partial"));
    assert_eq!(
        draft.message.as_ref().unwrap().block_sequences[&7],
        position
    );
    state.retire_previews();
    assert!(state.streaming.as_ref().unwrap().closed);
    assert_eq!(
        state.streaming.as_ref().unwrap().state,
        Some(ActivityState::Interrupted)
    );
    state.apply(SessionEvent::MessageStart { message: a });
    let current = state.streaming.as_ref().unwrap();
    assert!(!current.closed);
    assert!(current.blocks.is_empty());
    assert!(
        current
            .message
            .as_ref()
            .unwrap()
            .observation_sequence
            .unwrap()
            > position
    );
    assert!(state.suspended_streams.iter().all(|draft| draft.closed));
    assert!(state.suspended_streams.iter().any(|draft| matches!(draft.blocks.get(&7), Some(StreamingBlock::Thinking(text)) if text == "partial")));
}

#[test]
fn cold_history_does_not_claim_an_observed_order_but_keeps_live_identity() {
    use super::super::super::history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind};
    let entry = |id: &str| SessionEntry {
        meta: EntryMeta::new(Some(id.into()), None, None, json!({})),
        kind: SessionEntryKind::Message(stream_message(id, id)),
    };
    let batch = |entries| HistoryBatch {
        entries,
        leaf_id: None,
        usage: None,
        hooks: vec![],
        hook_retention: None,
    };
    let mut state = ConversationState::default();
    state.apply_history_batch(batch(vec![entry("saved")]), HistoryApplyMode::Full);
    assert_eq!(state.timeline_sequences, vec![None]);
    state.apply(SessionEvent::MessageStart {
        message: stream_message("live", "live"),
    });
    state.apply(SessionEvent::MessageEnd {
        message: stream_message("live", "live"),
    });
    let TimelineItem::Message(live) = &state.timeline[1] else {
        panic!("live")
    };
    let sequence = live.block_sequences[&0];
    state.apply_history_batch(
        batch(vec![entry("saved"), entry("live")]),
        HistoryApplyMode::Full,
    );
    assert_eq!(state.timeline.len(), 2);
    assert_eq!(state.timeline_sequences.len(), 2);
    let TimelineItem::HistoryMessage(live) = &state.timeline[1] else {
        panic!("saved live")
    };
    assert_eq!(live.block_sequences[&0], sequence);
}

fn usage(sequence: u64, tokens: u64) -> UsageSnapshot {
    UsageSnapshot {
        observation: Some(UsageObservation::new("owned-source".into(), sequence)),
        context_tokens: Some(tokens),
        last: TokenUsage {
            total: tokens,
            ..Default::default()
        },
        total: TokenUsage {
            total: 1000 + tokens,
            ..Default::default()
        },
        raw: json!({"opaque":{"native":"unchanged"}}),
        ..Default::default()
    }
}

#[test]
fn absolute_usage_survives_snapshot_and_rejects_older_history_without_reading_raw() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::UsageUpdated(usage(2, 28)));
    state.apply(SessionEvent::UsageUpdated(usage(2, 28)));
    assert_eq!(state.usage.as_ref().unwrap().total.total, 1028);
    assert!(state.timeline.is_empty());
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![],
            leaf_id: None,
            usage: None,
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    assert_eq!(
        state.context_tokens,
        Some(28),
        "absence of a captured usage observation cannot erase newer live usage"
    );
    assert_eq!(state.usage.as_ref().unwrap().total.total, 1028);
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![],
            leaf_id: None,
            usage: Some(usage(1, 9)),
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    assert_eq!(
        state.context_tokens,
        Some(28),
        "older captured history cannot roll back live observation"
    );
    state.apply(SessionEvent::UsageUpdated(usage(1, 9)));
    assert_eq!(state.context_tokens, Some(28));
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![],
            leaf_id: None,
            usage: Some(usage(3, 4)),
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Incremental,
    );
    assert_eq!(
        state.context_tokens,
        Some(4),
        "newer absolute occupancy may decrease after compaction"
    );
    let mut client = ConversationState::default();
    client.drafts.prompt = "local draft".into();
    client.replace_observation((&state).into());
    assert_eq!(client.usage, state.usage);
    assert_eq!(client.drafts.prompt, "local draft");
    client.reset_history_projection();
    assert!(client.usage.is_none());
    assert!(client.context_tokens.is_none());
}

#[test]
fn occupancy_only_usage_preserves_explicitly_unavailable_counters_through_adoption() {
    let snapshot = UsageSnapshot {
        counters_available: Some(false),
        context_tokens: Some(0),
        context_window: Some(1000),
        ..Default::default()
    };
    let mut state = ConversationState::default();
    state.apply(SessionEvent::UsageUpdated(snapshot.clone()));
    let mut client = ConversationState::default();
    client.replace_observation((&state).into());
    assert_eq!(client.usage, Some(snapshot));
    assert_eq!(client.context_tokens, Some(0));
    assert!(client.timeline.is_empty());
}

#[test]
fn canonical_compaction_reconciles_exact_activity_even_without_live_completion() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::CompactionObserved {
        source_id: "exact".into(),
        state: ActivityState::Running,
        raw: json!({"start":true}),
    });
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![SessionEntry {
                meta: EntryMeta::new(Some("exact".into()), None, None, json!({"completed":true})),
                kind: SessionEntryKind::CompactionMarker,
            }],
            leaf_id: Some("exact".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    assert_eq!(
        state.activities["compaction:exact"].state,
        ActivityState::Succeeded
    );
    assert!(state.activities["compaction:exact"].history_derived);
    assert_eq!(
        state
            .timeline
            .iter()
            .filter(|row| matches!(row, TimelineItem::Compaction(_)))
            .count(),
        1
    );
    state.apply(SessionEvent::CompactionObserved {
        source_id: "exact".into(),
        state: ActivityState::Running,
        raw: json!({"late":true}),
    });
    assert_eq!(
        state.activities["compaction:exact"].state,
        ActivityState::Succeeded
    );
}

#[test]
fn trim_hot_window_preserves_provisional_suffix_branch_proof_and_resets_on_full_reset() {
    use super::super::super::{
        activity::{ActivityItem, ActivityKind, ActivityTiming, ObservedToolTiming},
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::ContentBlock,
    };

    let mut state = ConversationState::default();
    let entries: Vec<SessionEntry> = (0..10usize)
        .map(|i| {
            let mut msg = stream_message(&format!("m-{i}"), &format!("body-{i}"));
            msg.source_entry_id = Some(format!("e-{i}"));
            if i == 0 {
                msg.blocks.push(ContentBlock::ToolCall {
                    id: "old-tool".into(),
                    name: "read".into(),
                    arguments: json!({}).into(),
                    argument_buffer: String::new(),
                });
            }
            if i == 9 {
                msg.blocks.push(ContentBlock::ToolCall {
                    id: "hot-tool".into(),
                    name: "read".into(),
                    arguments: json!({}).into(),
                    argument_buffer: String::new(),
                });
            }
            SessionEntry {
                meta: EntryMeta::new(
                    Some(format!("e-{i}")),
                    i.checked_sub(1).map(|p| format!("e-{p}")),
                    None,
                    json!({"payload": format!("raw-{i}")}),
                ),
                kind: SessionEntryKind::Message(msg),
            }
        })
        .collect();

    state.apply_history_batch(
        HistoryBatch {
            entries,
            leaf_id: Some("e-9".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    state.hidden_history_entries = Arc::new((0..6).map(|i| json!({"h": i}).into()).collect());

    let now = std::time::Instant::now();
    for (id, activity_state) in [
        ("old-tool", ActivityState::Succeeded),
        ("hot-tool", ActivityState::Succeeded),
        ("live-tool", ActivityState::Running),
    ] {
        state.activities.insert(
            id.into(),
            ActivityItem::new(id.into(), "read".into(), ActivityKind::Tool, activity_state, None),
        );
        state.tool_timings.insert(
            id.into(),
            ObservedToolTiming {
                tool_name: "read".into(),
                timing: ActivityTiming::Running { started_at: now },
            },
        );
    }

    // Add a live provisional message at the end.
    state.apply(SessionEvent::MessageStart {
        message: stream_message("live", "streaming"),
    });
    state.apply(SessionEvent::MessageEnd {
        message: stream_message("live", "done"),
    });

    // Requesting max_timeline_items = 2 keeps the live message + at least 1 confirmed item,
    // wait: normal_cut = 11 - 2 = 9, provisional = 10 -> cut = min(9, 10) = 9.
    let trim = state.trim_hot_window(2, 2, true);
    assert_eq!(trim.timeline_removed, 9);
    assert_eq!(trim.hidden_removed, 4);
    assert_eq!(trim.activities_pruned, 1);
    assert_eq!(state.timeline.len(), 2);
    assert!(matches!(state.timeline[1], TimelineItem::Message(_)));
    assert_eq!(state.hidden_history_entries.len(), 2);
    assert_eq!(state.trimmed_window(), Some((9, 4)));
    assert!(!state.activities.contains_key("old-tool"));
    assert!(state.activities.contains_key("hot-tool"));
    assert!(state.activities.contains_key("live-tool"));
    assert!(!state.tool_timings.contains_key("old-tool"));
    assert!(state.tool_timings.contains_key("hot-tool"));

    // Old entries stripped raw; ancestry skeleton and canonical branch proof stay intact.
    assert!(state.history_entries[0].raw.is_null());
    assert!(!state.history_entries[9].raw.is_null());
    assert_eq!(trim.raw_entries_stripped, 8);
    let snapshot = ConversationSnapshot::from(&state);
    let branch = snapshot
        .canonical_branch_messages()
        .expect("canonical branch stays provable");
    assert_eq!(branch.len(), 10);

    // Asking to trim below the provisional suffix must never cut into live rows.
    state.trim_hot_window(0, 2, false);
    assert_eq!(state.timeline.len(), 1);
    assert!(matches!(state.timeline[0], TimelineItem::Message(_)));

    // Full history reset clears trimmed window counters.
    state.reset_history_projection();
    assert_eq!(state.trimmed_window(), None);
}
