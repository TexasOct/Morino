//! Canonical payload containment for a producer preview with newer local text.
use std::collections::HashSet;

use morino_domain::session::{
    conversation::HistoryApplyMode,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    projection::{StreamingBlock, StreamingMessage},
};

use super::*;

const PRODUCER_A: &str = "producer-a";
const PRODUCER_B: &str = "producer-b";
const PREFIX: &str = "prefix";
const THINKING: &str = "UNCOMMITTED_NEWER_THINKING";
const OTHER_ACTIVE: &str = "other-active";
const CANONICAL_EQUAL: &str = "CANONICAL_EQUAL";
const PREFIX_NEWER: &str = "prefix-newer";
const PREVIEW_THINKING: &str = "PREVIEW_UNCOMMITTED_THINKING";
const CANONICAL_THINKING: &str = "CANONICAL_COMMITTED_THINKING";
const TOOL_CALL: &str = "call-1";
const TOOL_FIRST: &str = "tool-first-output";
const TOOL_SECOND: &str = "-tool-second-output";

fn preview<'a>(state: &'a ConversationState, producer: &str) -> Option<&'a StreamingMessage> {
    state
        .streaming
        .iter()
        .chain(state.suspended_streams.iter())
        .find(|draft| {
            draft
                .message
                .as_ref()
                .and_then(|message| message.producer_message_id.as_deref())
                == Some(producer)
        })
}

fn canonical_message(id: &str, text: &str) -> NormalizedMessage {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        json!({"canonical_entry": id, "content": [{"type": "text", "text": text}]}),
    );
    message.producer_message_id = Some(PRODUCER_A.into());
    message.source_entry_id = Some(id.into());
    message
}

fn canonical_batch(id: &str, message: NormalizedMessage) -> HistoryBatch {
    HistoryBatch {
        entries: vec![SessionEntry {
            meta: EntryMeta::new(Some(id.into()), None, None, json!({})),
            kind: SessionEntryKind::Message(message),
        }],
        leaf_id: Some(id.into()),
        usage: None,
        hooks: vec![],
        hook_retention: None,
    }
}

fn count_text(presentation: &Presentation, text: &str) -> usize {
    presentation
        .rows
        .iter()
        .filter(|row| row_text(row) == text)
        .count()
}

fn row_by_text<'a>(presentation: &'a Presentation, text: &str) -> Option<&'a DisplayRow> {
    presentation.rows.iter().find(|row| row_text(row) == text)
}

fn canonical_a<'a>(state: &'a ConversationState, id: &str) -> &'a NormalizedMessage {
    state
        .timeline
        .iter()
        .find_map(|item| match item {
            TimelineItem::HistoryMessage(message)
                if message.source_entry_id.as_deref() == Some(id) =>
            {
                Some(message)
            }
            _ => None,
        })
        .expect("canonical producer-a history message")
}

fn run_preview_payload_case(mode: HistoryApplyMode, suspended: bool) {
    let mut state = ConversationState::default();
    let mut presentation = Presentation::default();
    state.apply(SessionEvent::MessageStart {
        message: identified(PRODUCER_A, ContentBlock::Text(PREFIX.into())),
    });
    state.apply(SessionEvent::MessageUpdate {
        delta: MessageDelta::Thinking {
            index: 3,
            delta: THINKING.into(),
        },
    });
    if suspended {
        state.apply(SessionEvent::MessageStart {
            message: identified(PRODUCER_B, ContentBlock::Text(OTHER_ACTIVE.into())),
        });
    }
    presentation.update_read(observed(&state, 1), |_, _| true);

    let retained = preview(&state, PRODUCER_A)
        .unwrap_or_else(|| panic!("{mode:?} suspended={suspended}: producer-a preview"))
        .clone();
    let metadata = retained
        .message
        .as_ref()
        .expect("producer-a preview metadata");
    let observation = metadata
        .observation_sequence
        .unwrap_or_else(|| panic!("{mode:?} suspended={suspended}: preview observation"));
    let block_sequence = metadata
        .block_sequences
        .get(&3)
        .copied()
        .unwrap_or_else(|| panic!("{mode:?} suspended={suspended}: sparse block sequence"));
    assert_eq!(
        retained.blocks.get(&3),
        Some(&StreamingBlock::Thinking(THINKING.into())),
        "{mode:?} suspended={suspended}: sparse thinking evidence"
    );
    let thinking = row_by_text(&presentation, THINKING)
        .unwrap_or_else(|| panic!("{mode:?} suspended={suspended}: preview thinking row"));
    assert_eq!(
        thinking.sources[0].block_index, 3,
        "{mode:?} suspended={suspended}: preview thinking slot"
    );
    let (thinking_key, thinking_source) = (thinking.key, thinking.sources[0].key);

    state.apply_history_batch(
        canonical_batch("canonical-a", canonical_message("canonical-a", PREFIX)),
        mode,
    );

    let retained_after = preview(&state, PRODUCER_A)
        .unwrap_or_else(|| panic!("{mode:?} suspended={suspended}: preview lost on history"));
    assert_eq!(
        retained_after, &retained,
        "{mode:?} suspended={suspended}: history changed retained preview evidence"
    );

    let canonical = canonical_a(&state, "canonical-a");
    assert_eq!(
        canonical.source_entry_id.as_deref(),
        Some("canonical-a"),
        "{mode:?} suspended={suspended}: canonical source identity"
    );
    assert_eq!(
        canonical.producer_message_id.as_deref(),
        Some(PRODUCER_A),
        "{mode:?} suspended={suspended}: canonical producer identity"
    );
    assert_eq!(
        canonical.blocks,
        vec![ContentBlock::Text(PREFIX.into())],
        "{mode:?} suspended={suspended}: canonical payload"
    );
    assert_eq!(
        canonical.raw,
        json!({"canonical_entry": "canonical-a", "content": [{"type": "text", "text": PREFIX}]}),
        "{mode:?} suspended={suspended}: canonical raw payload"
    );
    assert_eq!(
        canonical.observation_sequence,
        Some(observation),
        "{mode:?} suspended={suspended}: preview order donation is the suppression boundary"
    );

    presentation.update_read(observed(&state, 2), |_, _| true);
    let rows = presentation.rows.iter().map(row_text).collect::<Vec<_>>();
    assert_eq!(
        count_text(&presentation, PREFIX),
        1,
        "{mode:?} suspended={suspended}: canonical prefix count; rows={rows:?}"
    );
    assert_eq!(
        count_text(&presentation, THINKING),
        1,
        "{mode:?} suspended={suspended}: uncommitted thinking count; rows={rows:?}"
    );
    assert_eq!(
        count_text(&presentation, OTHER_ACTIVE),
        usize::from(suspended),
        "{mode:?} suspended={suspended}: current preview count; rows={rows:?}"
    );
    let thinking = row_by_text(&presentation, THINKING).unwrap_or_else(|| {
        panic!("{mode:?} suspended={suspended}: thinking row after history; rows={rows:?}")
    });
    assert_eq!(
        thinking.key, thinking_key,
        "{mode:?} suspended={suspended}: thinking display key"
    );
    assert_eq!(
        thinking.sources[0].key, thinking_source,
        "{mode:?} suspended={suspended}: thinking source key"
    );
    assert_eq!(
        thinking.sources[0].block_index, 3,
        "{mode:?} suspended={suspended}: thinking sparse slot"
    );
    assert_eq!(
        preview(&state, PRODUCER_A)
            .and_then(|draft| draft.message.as_ref())
            .and_then(|message| message.block_sequences.get(&3)),
        Some(&block_sequence),
        "{mode:?} suspended={suspended}: sparse block sequence after projection"
    );
}

#[test]
fn canonical_prefix_keeps_newer_thinking_full_current() {
    run_preview_payload_case(HistoryApplyMode::Full, false);
}

#[test]
fn canonical_prefix_keeps_newer_thinking_full_suspended() {
    run_preview_payload_case(HistoryApplyMode::Full, true);
}

#[test]
fn canonical_prefix_keeps_newer_thinking_incremental_current() {
    run_preview_payload_case(HistoryApplyMode::Incremental, false);
}

#[test]
fn canonical_prefix_keeps_newer_thinking_incremental_suspended() {
    run_preview_payload_case(HistoryApplyMode::Incremental, true);
}

#[test]
fn equal_canonical_body_suppresses_display_but_retains_the_preview_payload() {
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        let mut state = ConversationState::default();
        let mut presentation = Presentation::default();
        state.apply(SessionEvent::MessageStart {
            message: identified(PRODUCER_A, ContentBlock::Text(CANONICAL_EQUAL.into())),
        });
        presentation.update_read(observed(&state, 1), |_, _| true);
        let retained = state
            .streaming
            .clone()
            .unwrap_or_else(|| panic!("{mode:?}: current preview before history"));
        assert_eq!(count_text(&presentation, CANONICAL_EQUAL), 1);

        state.apply_history_batch(
            canonical_batch(
                "canonical-equal",
                canonical_message("canonical-equal", CANONICAL_EQUAL),
            ),
            mode,
        );
        let canonical = canonical_a(&state, "canonical-equal").clone();
        assert_eq!(
            canonical.blocks,
            vec![ContentBlock::Text(CANONICAL_EQUAL.into())],
            "{mode:?}: equal canonical payload"
        );
        assert_eq!(
            canonical.raw,
            json!({"canonical_entry": "canonical-equal", "content": [{"type": "text", "text": CANONICAL_EQUAL}]}),
            "{mode:?}: equal canonical raw payload"
        );

        presentation.update_read(observed(&state, 2), |_, _| true);
        let rows = presentation.rows.iter().map(row_text).collect::<Vec<_>>();
        assert_eq!(
            count_text(&presentation, CANONICAL_EQUAL),
            1,
            "{mode:?}: equal canonical body count; rows={rows:?}"
        );
        assert_eq!(
            state.streaming.as_ref(),
            Some(&retained),
            "{mode:?}: display suppression must not release the retained preview payload"
        );
    }
}

#[test]
fn differing_canonical_text_keeps_the_newer_preview_keys_distinct() {
    for (mode, suspended) in [
        (HistoryApplyMode::Full, false),
        (HistoryApplyMode::Full, true),
        (HistoryApplyMode::Incremental, false),
        (HistoryApplyMode::Incremental, true),
    ] {
        let mut state = ConversationState::default();
        let mut presentation = Presentation::default();
        state.apply(SessionEvent::MessageStart {
            message: identified(PRODUCER_A, ContentBlock::Text(PREFIX_NEWER.into())),
        });
        if suspended {
            state.apply(SessionEvent::MessageStart {
                message: identified(PRODUCER_B, ContentBlock::Text(OTHER_ACTIVE.into())),
            });
        }
        presentation.update_read(observed(&state, 1), |_, _| true);
        let retained = preview(&state, PRODUCER_A)
            .unwrap_or_else(|| panic!("{mode:?} suspended={suspended}: preview"))
            .clone();
        let preview_row = row_by_text(&presentation, PREFIX_NEWER)
            .unwrap_or_else(|| panic!("{mode:?} suspended={suspended}: preview row"));
        let (preview_key, preview_source) = (preview_row.key, preview_row.sources[0].key);

        state.apply_history_batch(
            canonical_batch(
                "canonical-prefix",
                canonical_message("canonical-prefix", PREFIX),
            ),
            mode,
        );
        presentation.update_read(observed(&state, 2), |_, _| true);
        let rows = presentation.rows.iter().map(row_text).collect::<Vec<_>>();
        assert_eq!(
            count_text(&presentation, PREFIX_NEWER),
            1,
            "{mode:?} suspended={suspended}: newer preview body; rows={rows:?}"
        );
        assert_eq!(
            count_text(&presentation, PREFIX),
            1,
            "{mode:?} suspended={suspended}: canonical body; rows={rows:?}"
        );
        let preview_row = row_by_text(&presentation, PREFIX_NEWER)
            .unwrap_or_else(|| panic!("{mode:?} suspended={suspended}: retained row"));
        assert_eq!(
            preview_row.key, preview_key,
            "{mode:?} suspended={suspended}: preview display key"
        );
        assert_eq!(
            preview_row.sources[0].key, preview_source,
            "{mode:?} suspended={suspended}: preview source key"
        );
        let canonical_row = row_by_text(&presentation, PREFIX)
            .unwrap_or_else(|| panic!("{mode:?} suspended={suspended}: canonical row"));
        assert_ne!(
            canonical_row.key, preview_key,
            "{mode:?} suspended={suspended}: canonical display key"
        );
        assert_ne!(
            canonical_row.sources[0].key, preview_source,
            "{mode:?} suspended={suspended}: canonical source key"
        );
        let keys = presentation
            .rows
            .iter()
            .map(|row| row.key)
            .collect::<HashSet<_>>();
        assert_eq!(
            keys.len(),
            presentation.rows.len(),
            "{mode:?} suspended={suspended}: duplicate visible row keys; rows={rows:?}"
        );
        assert_eq!(
            preview(&state, PRODUCER_A),
            Some(&retained),
            "{mode:?} suspended={suspended}: retained preview payload"
        );
        let canonical = canonical_a(&state, "canonical-prefix");
        assert_eq!(
            canonical.raw,
            json!({"canonical_entry": "canonical-prefix", "content": [{"type": "text", "text": PREFIX}]}),
            "{mode:?} suspended={suspended}: canonical raw payload"
        );
        assert_eq!(
            canonical.source_entry_id.as_deref(),
            Some("canonical-prefix"),
            "{mode:?} suspended={suspended}: canonical source identity"
        );
    }
}

#[test]
fn differing_canonical_thinking_at_the_same_sparse_slot_is_not_covered() {
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        let mut state = ConversationState::default();
        let mut presentation = Presentation::default();
        state.apply(SessionEvent::MessageStart {
            message: identified(PRODUCER_A, ContentBlock::Text(PREFIX.into())),
        });
        state.apply(SessionEvent::MessageUpdate {
            delta: MessageDelta::Thinking {
                index: 3,
                delta: PREVIEW_THINKING.into(),
            },
        });
        presentation.update_read(observed(&state, 1), |_, _| true);
        let preview_row = row_by_text(&presentation, PREVIEW_THINKING)
            .unwrap_or_else(|| panic!("{mode:?}: preview thinking row"));
        let preview_key = preview_row.key;

        let mut message = canonical_message("canonical-thinking", PREFIX);
        message.blocks = vec![
            ContentBlock::Text(PREFIX.into()),
            ContentBlock::Text("slot-one".into()),
            ContentBlock::Text("slot-two".into()),
            ContentBlock::Thinking(CANONICAL_THINKING.into()),
        ];
        state.apply_history_batch(canonical_batch("canonical-thinking", message), mode);
        presentation.update_read(observed(&state, 2), |_, _| true);
        let rows = presentation.rows.iter().map(row_text).collect::<Vec<_>>();
        let preview_rows = presentation
            .rows
            .iter()
            .filter(|row| row_text(row) == PREVIEW_THINKING)
            .collect::<Vec<_>>();
        assert_eq!(
            preview_rows.len(),
            1,
            "{mode:?}: mismatched sparse thinking; rows={rows:?}"
        );
        assert_eq!(
            preview_rows[0].key, preview_key,
            "{mode:?}: mismatched thinking key"
        );
        assert_eq!(
            presentation
                .rows
                .iter()
                .filter(|row| row_text(row).contains(CANONICAL_THINKING))
                .count(),
            1,
            "{mode:?}: canonical thinking payload; rows={rows:?}"
        );
        assert_eq!(
            count_text(&presentation, PREFIX),
            1,
            "{mode:?}: canonical prefix count; rows={rows:?}"
        );
    }
}

#[test]
fn prefix_only_canonical_result_keeps_the_whole_aggregate_preview() {
    let mut state = ConversationState::default();
    let mut presentation = Presentation::default();
    let mut result = NormalizedMessage::new(
        MessageRole::ToolResult,
        vec![],
        json!({"preview_result": true}),
    );
    result.producer_message_id = Some(PRODUCER_A.into());
    result.tool_call_id = Some(TOOL_CALL.into());
    result.tool_name = Some("read".into());
    state.apply(SessionEvent::MessageStart { message: result });
    state.apply(SessionEvent::MessageUpdate {
        delta: MessageDelta::Text {
            index: 0,
            delta: TOOL_FIRST.into(),
        },
    });
    state.apply(SessionEvent::MessageUpdate {
        delta: MessageDelta::Text {
            index: 2,
            delta: TOOL_SECOND.into(),
        },
    });
    presentation.update_read(observed(&state, 1), |_, _| true);
    let retained = preview(&state, PRODUCER_A)
        .expect("tool result preview")
        .clone();
    let aggregate = presentation
        .rows
        .iter()
        .find(|row| {
            let text = row_text(row);
            text.contains(TOOL_FIRST) && text.contains(TOOL_SECOND)
        })
        .expect("whole aggregate preview");
    let (aggregate_key, aggregate_source) = (aggregate.key, aggregate.sources[0].key);

    let mut message = NormalizedMessage::new(
        MessageRole::ToolResult,
        vec![ContentBlock::Text(TOOL_FIRST.into())],
        json!({"canonical_entry": "canonical-result", "content": [{"type": "text", "text": TOOL_FIRST}]}),
    );
    message.producer_message_id = Some(PRODUCER_A.into());
    message.tool_call_id = Some(TOOL_CALL.into());
    message.tool_name = Some("read".into());
    message.source_entry_id = Some("canonical-result".into());
    state.apply_history_batch(
        canonical_batch("canonical-result", message),
        HistoryApplyMode::Full,
    );
    presentation.update_read(observed(&state, 2), |_, _| true);
    let rows = presentation.rows.iter().map(row_text).collect::<Vec<_>>();
    let aggregate = presentation
        .rows
        .iter()
        .find(|row| {
            let text = row_text(row);
            text.contains(TOOL_FIRST) && text.contains(TOOL_SECOND)
        })
        .unwrap_or_else(|| panic!("whole aggregate after history; rows={rows:?}"));
    assert_eq!(aggregate.key, aggregate_key, "aggregate display key");
    assert_eq!(
        aggregate.sources[0].key, aggregate_source,
        "aggregate source key"
    );
    assert_eq!(
        presentation
            .rows
            .iter()
            .filter(|row| row_text(row).contains(TOOL_FIRST))
            .count(),
        2,
        "aggregate plus canonical payload; rows={rows:?}"
    );
    assert_eq!(
        count_text(&presentation, TOOL_FIRST),
        1,
        "canonical exact body; rows={rows:?}"
    );
    assert_eq!(
        preview(&state, PRODUCER_A),
        Some(&retained),
        "aggregate preview payload"
    );
    assert_eq!(
        canonical_a(&state, "canonical-result").raw,
        json!({"canonical_entry": "canonical-result", "content": [{"type": "text", "text": TOOL_FIRST}]}),
        "canonical raw payload"
    );
}

#[test]
fn two_canonical_ids_with_one_producer_do_not_hide_the_preview() {
    let mut state = ConversationState::default();
    let mut presentation = Presentation::default();
    state.apply(SessionEvent::MessageStart {
        message: identified(PRODUCER_A, ContentBlock::Text(PREFIX.into())),
    });
    let observation = preview(&state, PRODUCER_A)
        .and_then(|draft| draft.message.as_ref())
        .and_then(|message| message.observation_sequence)
        .expect("preview observation");
    presentation.update_read(observed(&state, 1), |_, _| true);
    let retained = preview(&state, PRODUCER_A).expect("preview").clone();
    let preview_row = row_by_text(&presentation, PREFIX).expect("preview row");
    let (preview_key, preview_source) = (preview_row.key, preview_row.sources[0].key);

    let mut first = canonical_message("canonical-one", PREFIX);
    first.observation_sequence = Some(observation);
    let mut second = canonical_message("canonical-two", "canonical-other");
    second.observation_sequence = Some(observation);
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![
                SessionEntry {
                    meta: EntryMeta::new(Some("canonical-one".into()), None, None, json!({})),
                    kind: SessionEntryKind::Message(first),
                },
                SessionEntry {
                    meta: EntryMeta::new(Some("canonical-two".into()), None, None, json!({})),
                    kind: SessionEntryKind::Message(second),
                },
            ],
            leaf_id: Some("canonical-two".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    presentation.update_read(observed(&state, 2), |_, _| true);
    let rows = presentation.rows.iter().map(row_text).collect::<Vec<_>>();
    let visible = presentation
        .rows
        .iter()
        .filter(|row| row_text(row) == PREFIX)
        .collect::<Vec<_>>();
    assert_eq!(
        visible.len(),
        2,
        "preview plus canonical row; rows={rows:?}"
    );
    assert!(
        visible.iter().any(|row| row.key == preview_key),
        "preview native contribution remains; rows={rows:?}"
    );
    let canonical = visible
        .iter()
        .find(|row| row.key != preview_key)
        .unwrap_or_else(|| panic!("distinct canonical row; rows={rows:?}"));
    assert_ne!(
        canonical.sources[0].key, preview_source,
        "canonical source key"
    );
    assert_eq!(
        preview(&state, PRODUCER_A),
        Some(&retained),
        "ambiguous canonical history must not rewrite the preview"
    );
    assert_eq!(
        canonical_a(&state, "canonical-one")
            .source_entry_id
            .as_deref(),
        Some("canonical-one")
    );
    assert_eq!(
        canonical_a(&state, "canonical-two")
            .source_entry_id
            .as_deref(),
        Some("canonical-two")
    );
}
