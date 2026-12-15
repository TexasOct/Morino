use serde_json::json;

use crate::session::{
    conversation::{HistoryApplyMode, TimelineItem},
    event::SessionEvent,
    history::{CanonicalEntryKind, EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, HistoryReconciliation, MessageDelta, MessageRole, NormalizedMessage},
    projection::ConversationState,
};

fn metadata_message(
    producer: Option<&str>,
    role: MessageRole,
    raw: serde_json::Value,
) -> NormalizedMessage {
    let mut message = NormalizedMessage::new(role, Vec::new(), raw);
    message.producer_message_id = producer.map(str::to_owned);
    message
}

fn text_message(
    producer: Option<&str>,
    role: MessageRole,
    text: &str,
    raw: serde_json::Value,
) -> NormalizedMessage {
    let mut message = NormalizedMessage::new(role, vec![ContentBlock::Text(text.into())], raw);
    message.producer_message_id = producer.map(str::to_owned);
    message
}

fn canonical_entry(id: &str, mut message: NormalizedMessage) -> SessionEntry {
    message.source_entry_id = Some(id.into());
    SessionEntry {
        meta: EntryMeta::new(Some(id.into()), None, None, json!({"entry": id})),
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

fn history_messages(state: &ConversationState) -> Vec<&NormalizedMessage> {
    state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::HistoryMessage(message) => Some(message),
            _ => None,
        })
        .collect()
}

fn live_messages(state: &ConversationState) -> Vec<&NormalizedMessage> {
    state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) => Some(message),
            _ => None,
        })
        .collect()
}

fn only_history(state: &ConversationState) -> &NormalizedMessage {
    let history = history_messages(state);
    assert_eq!(history.len(), 1, "expected one canonical history row");
    history[0]
}

#[test]
fn confirmed_canonical_before_end_hands_off_exact_producer_order() {
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        let mut state = ConversationState::default();
        let raw = json!({"producer":"producer-1","kind":"assistant"});
        state.apply(SessionEvent::MessageStart {
            message: metadata_message(Some("producer-1"), MessageRole::Assistant, json!({})),
        });
        state.apply(SessionEvent::MessageUpdate {
            delta: MessageDelta::Thinking {
                index: 3,
                delta: "partial".into(),
            },
        });
        let preview = state
            .streaming
            .as_ref()
            .and_then(|draft| draft.message.as_ref())
            .expect("identified start has preview metadata");
        let observation = preview
            .observation_sequence
            .expect("preview has local observation order");
        let block_sequences = preview.block_sequences.clone();
        assert_eq!(
            block_sequences.keys().copied().collect::<Vec<_>>(),
            vec![3],
            "sparse slot stays sparse"
        );

        let final_message = text_message(
            Some("producer-1"),
            MessageRole::Assistant,
            "final body",
            raw.clone(),
        );
        let expected_id = "canonical-1";
        let expected_raw = final_message.raw.clone();
        let expected_blocks = final_message.blocks.clone();
        state.apply_history_batch(
            batch(vec![canonical_entry(expected_id, final_message.clone())]),
            mode,
        );

        let history = only_history(&state);
        assert_eq!(history.source_entry_id.as_deref(), Some(expected_id));
        assert_eq!(history.observation_sequence, Some(observation));
        assert_eq!(history.block_sequences, block_sequences);
        assert_eq!(history.raw, expected_raw);
        assert_eq!(history.blocks, expected_blocks);
        assert_eq!(
            state.history_entries[0].canonical_kind,
            CanonicalEntryKind::Message
        );
        assert_eq!(live_messages(&state).len(), 0);
        let cursor = state.last_entry_id.clone();
        let leaf = state.leaf_id.clone();
        assert_eq!(cursor.as_deref(), Some(expected_id));

        state.apply(SessionEvent::MessageEnd {
            message: final_message,
        });

        assert!(state.streaming.is_none());
        assert_eq!(state.timeline.len(), 1, "{mode:?}");
        assert_eq!(live_messages(&state).len(), 0, "{mode:?}");
        let history = only_history(&state);
        assert_eq!(
            history.source_entry_id.as_deref(),
            Some(expected_id),
            "{mode:?}"
        );
        assert_eq!(history.observation_sequence, Some(observation), "{mode:?}");
        assert_eq!(history.block_sequences, block_sequences, "{mode:?}");
        assert_eq!(history.raw, expected_raw, "{mode:?}");
        assert_eq!(history.blocks, expected_blocks, "{mode:?}");
        assert_eq!(state.last_entry_id, cursor, "{mode:?}");
        assert_eq!(state.leaf_id, leaf, "{mode:?}");
    }
}

#[test]
fn suspended_interleaved_producer_hands_off_without_retiring_other_preview() {
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        let mut state = ConversationState::default();
        state.apply(SessionEvent::MessageStart {
            message: metadata_message(Some("producer-a"), MessageRole::Assistant, json!({})),
        });
        state.apply(SessionEvent::MessageUpdate {
            delta: MessageDelta::Thinking {
                index: 3,
                delta: "a-partial".into(),
            },
        });
        let a_observation = state
            .streaming
            .as_ref()
            .and_then(|draft| draft.message.as_ref())
            .and_then(|message| message.observation_sequence)
            .expect("producer-a preview has observation order");
        let a_blocks = state
            .streaming
            .as_ref()
            .and_then(|draft| draft.message.as_ref())
            .map(|message| message.block_sequences.clone())
            .expect("producer-a preview has metadata");
        state.apply(SessionEvent::MessageStart {
            message: metadata_message(Some("producer-b"), MessageRole::Assistant, json!({})),
        });
        assert_eq!(state.suspended_streams.len(), 1);
        let b_observation = state
            .streaming
            .as_ref()
            .and_then(|draft| draft.message.as_ref())
            .and_then(|message| message.observation_sequence)
            .expect("producer-b is the active preview");

        let a_final = text_message(
            Some("producer-a"),
            MessageRole::Assistant,
            "a final",
            json!({"producer":"producer-a"}),
        );
        state.apply_history_batch(
            batch(vec![canonical_entry("canonical-a", a_final.clone())]),
            mode,
        );
        let history = only_history(&state);
        assert_eq!(history.source_entry_id.as_deref(), Some("canonical-a"));
        assert_eq!(history.observation_sequence, Some(a_observation));
        assert_eq!(history.block_sequences, a_blocks);
        assert_eq!(
            state
                .streaming
                .as_ref()
                .and_then(|draft| draft.message.as_ref())
                .and_then(|message| message.observation_sequence),
            Some(b_observation),
            "the interleaved producer-b preview is untouched"
        );

        state.apply(SessionEvent::MessageEnd { message: a_final });
        assert!(state.streaming.is_some(), "producer-b keeps streaming");
        assert!(
            state.suspended_streams.is_empty(),
            "producer-a preview settled"
        );
        assert_eq!(state.timeline.len(), 1);
        assert_eq!(live_messages(&state).len(), 0);
        assert_eq!(
            only_history(&state).source_entry_id.as_deref(),
            Some("canonical-a")
        );

        state.apply(SessionEvent::MessageEnd {
            message: text_message(
                Some("producer-b"),
                MessageRole::Assistant,
                "b final",
                json!({"producer":"producer-b"}),
            ),
        });
        assert_eq!(state.timeline.len(), 2);
        assert_eq!(history_messages(&state).len(), 1);
        let live = live_messages(&state);
        assert_eq!(live.len(), 1);
        assert_eq!(live[0].producer_message_id.as_deref(), Some("producer-b"));
    }
}

#[test]
fn end_before_confirmed_history_keeps_existing_replacement_path() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart {
        message: metadata_message(Some("producer-1"), MessageRole::Assistant, json!({})),
    });
    state.apply(SessionEvent::MessageUpdate {
        delta: MessageDelta::Thinking {
            index: 2,
            delta: "partial".into(),
        },
    });
    let observation = state
        .streaming
        .as_ref()
        .and_then(|draft| draft.message.as_ref())
        .and_then(|message| message.observation_sequence)
        .expect("preview has observation order");
    let final_message = text_message(
        Some("producer-1"),
        MessageRole::Assistant,
        "final",
        json!({"producer":"producer-1"}),
    );
    state.apply(SessionEvent::MessageEnd {
        message: final_message.clone(),
    });
    assert_eq!(live_messages(&state).len(), 1);

    state.apply_history_batch(
        batch(vec![canonical_entry("canonical-1", final_message.clone())]),
        HistoryApplyMode::Full,
    );
    assert_eq!(state.timeline.len(), 1);
    assert_eq!(live_messages(&state).len(), 0);
    let history = only_history(&state);
    assert_eq!(history.source_entry_id.as_deref(), Some("canonical-1"));
    assert_eq!(history.observation_sequence, Some(observation));
    assert_eq!(history.raw, final_message.raw);
    assert_eq!(history.blocks, final_message.blocks);
}

#[test]
fn different_producer_with_equal_text_keeps_the_live_row() {
    let mut state = ConversationState::default();
    let raw = json!({"same":"payload"});
    state.apply(SessionEvent::MessageStart {
        message: metadata_message(Some("live-producer"), MessageRole::Assistant, json!({})),
    });
    state.apply_history_batch(
        batch(vec![canonical_entry(
            "canonical-1",
            text_message(
                Some("history-producer"),
                MessageRole::Assistant,
                "same",
                raw.clone(),
            ),
        )]),
        HistoryApplyMode::Incremental,
    );
    assert_eq!(only_history(&state).observation_sequence, None);
    state.apply(SessionEvent::MessageEnd {
        message: text_message(Some("live-producer"), MessageRole::Assistant, "same", raw),
    });
    assert_eq!(state.timeline.len(), 2);
    assert_eq!(history_messages(&state).len(), 1);
    let live = live_messages(&state);
    assert_eq!(live.len(), 1);
    assert_eq!(
        live[0].producer_message_id.as_deref(),
        Some("live-producer")
    );
    assert!(
        live[0].source_entry_id.is_none(),
        "the live row keeps its own identity"
    );
}

#[test]
fn missing_or_blank_producer_cannot_donate_or_suppress() {
    for producer in [None, Some("   ")] {
        let mut state = ConversationState::default();
        let raw = json!({"same":"payload"});
        state.apply(SessionEvent::MessageStart {
            message: metadata_message(producer, MessageRole::Assistant, json!({})),
        });
        state.apply_history_batch(
            batch(vec![canonical_entry(
                "canonical-1",
                text_message(producer, MessageRole::Assistant, "same", raw.clone()),
            )]),
            HistoryApplyMode::Incremental,
        );
        assert_eq!(
            only_history(&state).observation_sequence,
            None,
            "no local order was inherited from {producer:?}"
        );
        state.apply(SessionEvent::MessageEnd {
            message: text_message(producer, MessageRole::Assistant, "same", raw),
        });
        assert_eq!(state.timeline.len(), 2, "{producer:?}");
        assert_eq!(live_messages(&state).len(), 1, "{producer:?}");
    }
}

#[test]
fn pre_existing_equal_history_without_matching_order_keeps_the_live_row() {
    let mut state = ConversationState::default();
    let raw = json!({"same":"payload"});
    state.apply_history_batch(
        batch(vec![canonical_entry(
            "canonical-1",
            text_message(
                Some("producer-1"),
                MessageRole::Assistant,
                "same",
                raw.clone(),
            ),
        )]),
        HistoryApplyMode::Full,
    );
    assert_eq!(only_history(&state).observation_sequence, None);

    state.apply(SessionEvent::MessageStart {
        message: metadata_message(Some("producer-1"), MessageRole::Assistant, json!({})),
    });
    state.apply(SessionEvent::MessageEnd {
        message: text_message(Some("producer-1"), MessageRole::Assistant, "same", raw),
    });
    assert_eq!(state.timeline.len(), 2);
    assert_eq!(history_messages(&state).len(), 1);
    let live = live_messages(&state);
    assert_eq!(live.len(), 1);
    assert!(
        live[0].observation_sequence.is_some(),
        "the unrelated start has its own local sequence"
    );
}

#[test]
fn mismatched_role_or_tool_identity_keeps_the_live_row() {
    let raw = json!({"same":"payload"});
    let mut role_state = ConversationState::default();
    role_state.apply(SessionEvent::MessageStart {
        message: metadata_message(Some("producer-1"), MessageRole::User, json!({})),
    });
    role_state.apply_history_batch(
        batch(vec![canonical_entry(
            "canonical-role",
            text_message(
                Some("producer-1"),
                MessageRole::Assistant,
                "same",
                raw.clone(),
            ),
        )]),
        HistoryApplyMode::Incremental,
    );
    assert_eq!(only_history(&role_state).observation_sequence, None);
    role_state.apply(SessionEvent::MessageEnd {
        message: text_message(Some("producer-1"), MessageRole::User, "same", raw.clone()),
    });
    assert_eq!(role_state.timeline.len(), 2);
    assert_eq!(live_messages(&role_state).len(), 1);

    let mut tool_state = ConversationState::default();
    let mut start = metadata_message(Some("producer-2"), MessageRole::ToolResult, json!({}));
    start.tool_call_id = Some("call-live".into());
    start.tool_name = Some("read".into());
    tool_state.apply(SessionEvent::MessageStart { message: start });
    let mut history = text_message(
        Some("producer-2"),
        MessageRole::ToolResult,
        "same",
        raw.clone(),
    );
    history.tool_call_id = Some("call-history".into());
    history.tool_name = Some("read".into());
    tool_state.apply_history_batch(
        batch(vec![canonical_entry("canonical-tool", history)]),
        HistoryApplyMode::Incremental,
    );
    assert_eq!(only_history(&tool_state).observation_sequence, None);
    let mut live = text_message(Some("producer-2"), MessageRole::ToolResult, "same", raw);
    live.tool_call_id = Some("call-live".into());
    live.tool_name = Some("read".into());
    tool_state.apply(SessionEvent::MessageEnd { message: live });
    assert_eq!(tool_state.timeline.len(), 2);
    assert_eq!(live_messages(&tool_state).len(), 1);
}

#[test]
fn conflicting_normalized_final_body_keeps_the_live_row() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart {
        message: metadata_message(Some("producer-1"), MessageRole::Assistant, json!({})),
    });
    let mut history = text_message(
        Some("producer-1"),
        MessageRole::Assistant,
        "saved body",
        json!({"wrapper":"history"}),
    );
    history.history_reconciliation = HistoryReconciliation::NormalizedContent;
    state.apply_history_batch(
        batch(vec![canonical_entry("canonical-1", history)]),
        HistoryApplyMode::Incremental,
    );
    let observation = only_history(&state).observation_sequence;
    assert!(observation.is_some(), "the preview donated local order");

    let mut live = text_message(
        Some("producer-1"),
        MessageRole::Assistant,
        "live body",
        json!({"wrapper":"live"}),
    );
    live.history_reconciliation = HistoryReconciliation::NormalizedContent;
    state.apply(SessionEvent::MessageEnd { message: live });
    assert_eq!(state.timeline.len(), 2);
    assert_eq!(history_messages(&state).len(), 1);
    assert_eq!(live_messages(&state).len(), 1);
    assert_eq!(only_history(&state).observation_sequence, observation);
}

#[test]
fn ambiguous_producer_or_duplicate_metadata_keeps_the_live_row() {
    let raw = json!({"same":"payload"});
    let mut distinct_ids = ConversationState::default();
    distinct_ids.apply_history_batch(
        batch(vec![canonical_entry(
            "canonical-a",
            text_message(
                Some("producer-1"),
                MessageRole::Assistant,
                "same",
                raw.clone(),
            ),
        )]),
        HistoryApplyMode::Incremental,
    );
    assert_eq!(only_history(&distinct_ids).observation_sequence, None);
    distinct_ids.apply(SessionEvent::MessageStart {
        message: metadata_message(Some("producer-1"), MessageRole::Assistant, json!({})),
    });
    distinct_ids.apply_history_batch(
        batch(vec![canonical_entry(
            "canonical-b",
            text_message(
                Some("producer-1"),
                MessageRole::Assistant,
                "same",
                raw.clone(),
            ),
        )]),
        HistoryApplyMode::Incremental,
    );
    let history = history_messages(&distinct_ids);
    assert_eq!(history.len(), 2);
    assert_eq!(
        history[1].observation_sequence, None,
        "a different native ID cannot infer continuity"
    );
    distinct_ids.apply(SessionEvent::MessageEnd {
        message: text_message(
            Some("producer-1"),
            MessageRole::Assistant,
            "same",
            raw.clone(),
        ),
    });
    assert_eq!(distinct_ids.timeline.len(), 3);
    assert_eq!(history_messages(&distinct_ids).len(), 2);
    assert_eq!(live_messages(&distinct_ids).len(), 1);

    let mut duplicate_meta = ConversationState::default();
    duplicate_meta.apply(SessionEvent::MessageStart {
        message: metadata_message(Some("producer-2"), MessageRole::Assistant, json!({})),
    });
    let entry = canonical_entry(
        "canonical-c",
        text_message(
            Some("producer-2"),
            MessageRole::Assistant,
            "same",
            raw.clone(),
        ),
    );
    duplicate_meta.apply_history_batch(
        batch(vec![entry.clone(), entry]),
        HistoryApplyMode::Incremental,
    );
    assert_eq!(
        duplicate_meta
            .history_entries
            .iter()
            .filter(|meta| meta.id.as_deref() == Some("canonical-c"))
            .count(),
        2
    );
    duplicate_meta.apply(SessionEvent::MessageEnd {
        message: text_message(Some("producer-2"), MessageRole::Assistant, "same", raw),
    });
    assert_eq!(duplicate_meta.timeline.len(), 2);
    assert_eq!(history_messages(&duplicate_meta).len(), 1);
    assert_eq!(live_messages(&duplicate_meta).len(), 1);
}

#[test]
fn unconfirmed_appended_entry_cannot_suppress_the_live_row() {
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageStart {
        message: metadata_message(Some("producer-1"), MessageRole::Assistant, json!({})),
    });
    let final_message = text_message(
        Some("producer-1"),
        MessageRole::Assistant,
        "final",
        json!({"producer":"producer-1"}),
    );
    state.apply_appended_entry(canonical_entry("pending-1", final_message.clone()));
    assert_eq!(state.pending_appended_entries.len(), 1);
    assert_eq!(state.history_entries.len(), 1);
    assert_eq!(
        state.history_entries[0].canonical_kind,
        CanonicalEntryKind::Unknown,
        "an appended observation is not canonical proof"
    );
    assert!(only_history(&state).observation_sequence.is_some());

    state.apply(SessionEvent::MessageEnd {
        message: final_message,
    });
    assert_eq!(state.timeline.len(), 2);
    assert_eq!(state.pending_appended_entries.len(), 1);
    assert_eq!(history_messages(&state).len(), 1);
    assert_eq!(live_messages(&state).len(), 1);
}

#[test]
fn short_end_keeps_the_only_full_body_until_exact_history() {
    for interleaved in [false, true] {
        let mut state = ConversationState::default();
        let make = |text| {
            text_message(
                Some("producer-a"),
                MessageRole::Assistant,
                text,
                json!({"body": text}),
            )
        };
        state.apply(SessionEvent::MessageStart {
            message: make("正文"),
        });
        state.apply(SessionEvent::MessageUpdate {
            delta: MessageDelta::Text {
                index: 0,
                delta: "未保存的后缀".into(),
            },
        });
        if interleaved {
            state.apply(SessionEvent::MessageStart {
                message: text_message(
                    Some("producer-b"),
                    MessageRole::Assistant,
                    "another stream",
                    json!({}),
                ),
            });
        }
        let usage = state.preview_usage();
        state.apply(SessionEvent::MessageEnd {
            message: make("正文"),
        });
        assert_eq!(state.preview_usage(), usage);
        let retained = &state.suspended_streams[0];
        assert!(retained.closed);
        assert_eq!(
            retained.blocks.get(&0).unwrap().to_content_block(),
            ContentBlock::Text("正文未保存的后缀".into())
        );
        let seq = retained.message.as_ref().unwrap().observation_sequence;
        assert!(live_messages(&state).is_empty());

        state.apply(SessionEvent::MessageEnd {
            message: make("正文未保存的后缀"),
        });
        assert_eq!(
            state.preview_usage(),
            usage,
            "duplicate ends are not receipts"
        );
        assert!(live_messages(&state).is_empty());

        let incomplete = batch(vec![canonical_entry("saved", make("正文"))]);
        state.apply_history_batch(incomplete, HistoryApplyMode::Full);
        assert_eq!(
            state.preview_usage(),
            usage,
            "partial history cannot release custody"
        );

        let complete = batch(vec![canonical_entry("saved", make("正文未保存的后缀"))]);
        state.apply_history_batch(complete.clone(), HistoryApplyMode::Full);
        let settled = state.preview_usage();
        assert_eq!(settled.previews, usage.previews - 1);
        assert!(settled.payload_bytes < usage.payload_bytes);
        assert_eq!(only_history(&state).observation_sequence, seq);
        assert_eq!(
            only_history(&state).content_blocks(),
            make("正文未保存的后缀").content_blocks()
        );
        state.apply_history_batch(complete, HistoryApplyMode::Full);
        assert_eq!(
            state.preview_usage(),
            settled,
            "a replay may not retire another preview"
        );
        assert_eq!(only_history(&state).observation_sequence, seq);
        state.apply(SessionEvent::MessageEnd {
            message: make("正文"),
        });
        assert!(
            live_messages(&state).is_empty(),
            "late short end must not duplicate the saved row"
        );
        assert_eq!(state.preview_usage(), settled);
    }
}

#[test]
fn short_end_body_survives_an_ambiguous_receipt_and_a_source_retirement() {
    let mut state = ConversationState::default();
    let make = |text| {
        text_message(
            Some("producer-a"),
            MessageRole::Assistant,
            text,
            json!({"body": text}),
        )
    };
    state.apply(SessionEvent::MessageStart {
        message: make("one two"),
    });
    state.apply(SessionEvent::MessageEnd {
        message: make("one"),
    });
    let retained = state.preview_usage();
    let entry = canonical_entry("saved", make("one two"));
    state.apply_history_batch(
        batch(vec![entry.clone(), entry.clone()]),
        HistoryApplyMode::Full,
    );
    assert_eq!(state.preview_usage(), retained);
    state.retire_previews();
    state.apply_history_batch(batch(vec![entry]), HistoryApplyMode::Full);
    assert_eq!(
        state.preview_usage(),
        retained,
        "new source cannot claim the old preview"
    );
}

#[test]
fn closed_preview_cannot_donate_local_observation() {
    let mut state = ConversationState::default();
    let raw = json!({"same":"payload"});
    state.apply(SessionEvent::MessageStart {
        message: metadata_message(Some("producer-1"), MessageRole::Assistant, json!({})),
    });
    state.apply(SessionEvent::MessageStart {
        message: metadata_message(Some("producer-2"), MessageRole::Assistant, json!({})),
    });
    assert_eq!(state.suspended_streams.len(), 1);
    state.retire_previews();
    assert!(state.suspended_streams[0].closed);
    assert!(state.streaming.as_ref().is_some_and(|draft| draft.closed));

    state.apply_history_batch(
        batch(vec![canonical_entry(
            "canonical-1",
            text_message(
                Some("producer-1"),
                MessageRole::Assistant,
                "same",
                raw.clone(),
            ),
        )]),
        HistoryApplyMode::Incremental,
    );
    assert_eq!(
        only_history(&state).observation_sequence,
        None,
        "a closed preview must not donate order"
    );

    state.apply(SessionEvent::MessageEnd {
        message: text_message(Some("producer-1"), MessageRole::Assistant, "same", raw),
    });
    assert_eq!(state.timeline.len(), 2);
    assert_eq!(history_messages(&state).len(), 1);
    assert_eq!(live_messages(&state).len(), 1);
}
