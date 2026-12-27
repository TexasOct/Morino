//! Both native and observed streams use the same information/prose projection.
use super::*;
use crate::message::input::LiveMessage;

fn live(key: &str, text: &str) -> LiveMessage {
    LiveMessage::new(key, thinking_message(text))
        .with_block_offset(Some(0))
        .with_streaming(true)
}
fn thinking_message(text: &str) -> NormalizedMessage {
    NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Thinking(text.into())],
        json!({}),
    )
}

#[test]
fn observed_tokens_reuse_history_and_disclosure_then_handoff_only_by_record_id() {
    let timeline = vec![TimelineItem::Message(NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("task".into())],
        json!({}),
    ))];
    let activities = BTreeMap::new();
    let mut presentation = Presentation::default();
    let mut first_key = None;
    for sequence in 0..20 {
        let mut live = live("exact-attempt:block", &format!("thinking {sequence}"));
        if sequence == 19 {
            live = live.with_canonical_id(Some("record".into()));
        }
        let messages = [live];
        let mut input = read(&timeline, &activities).with_live_messages(&messages);
        input.stream = TranscriptRevision::Canonical(sequence);
        presentation.update_read(input, |_, _| true);
        let key = presentation.rows[1].key;
        assert_eq!(*first_key.get_or_insert(key), key);
        assert_eq!(
            presentation.committed_visits, 1,
            "tokens must not revisit history"
        );
    }
    let mut committed = thinking_message("thinking 19");
    committed.source_entry_id = Some("record".into());
    let timeline = [timeline[0].clone(), TimelineItem::HistoryMessage(committed)];
    let receipt =
        [live("exact-attempt:block", "thinking 19").with_canonical_id(Some("record".into()))];
    let mut input = read(&timeline, &activities).with_live_messages(&receipt);
    input.sources = TranscriptRevision::Canonical(1);
    input.stream = TranscriptRevision::Canonical(20);
    presentation.update_read(input, |_, _| true);
    assert_eq!(presentation.rows.len(), 2);
    assert_eq!(presentation.rows[1].key, first_key.unwrap());
    assert_eq!(presentation.rows[1].sources[0].timeline_index, Some(1));
}

#[test]
fn same_text_different_producer_keys_never_share_disclosure_identity() {
    let activities = BTreeMap::new();
    let messages = [
        live("first-attempt:0", "same"),
        live("second-attempt:0", "same"),
    ];
    let mut presentation = Presentation::default();
    presentation.update_read(
        read(&[], &activities).with_live_messages(&messages),
        |_, _| true,
    );
    assert_eq!(presentation.rows.len(), 2);
    assert_ne!(presentation.rows[0].key, presentation.rows[1].key);
    let first = presentation.rows[1].key;
    let mut input = read(&[], &activities).with_live_messages(&messages[1..]);
    input.stream = TranscriptRevision::Canonical(1);
    presentation.update_read(input, |_, _| true);
    assert_eq!(presentation.rows[0].key, first);
}

#[test]
fn handoff_uses_original_block_offsets_and_never_equal_text_or_foreign_child() {
    let activities = BTreeMap::new();
    let mut presentation = Presentation::default();
    let messages = [
        live("same-message:0", "same").with_block_offset(Some(0)),
        live("same-message:1", "same").with_block_offset(Some(1)),
    ];
    let mut input = read(&[], &activities).with_live_messages(&messages);
    input.sources = TranscriptRevision::Child {
        identity: "first-child",
        evidence: "empty",
    };
    presentation.update_read(input, |_, _| true);
    let keys: Vec<_> = presentation.rows.iter().map(|row| row.key).collect();
    let mut message = thinking_message("same");
    message.blocks.push(ContentBlock::Thinking("same".into()));
    message.source_entry_id = Some("record".into());
    let timeline = [TimelineItem::HistoryMessage(message)];
    let receipt: Vec<_> = messages
        .into_iter()
        .map(|message| message.with_canonical_id(Some("record".into())))
        .collect();
    let mut input = read(&timeline, &activities).with_live_messages(&receipt);
    input.sources = TranscriptRevision::Child {
        identity: "first-child",
        evidence: "committed",
    };
    input.stream = TranscriptRevision::Canonical(1);
    presentation.update_read(input, |_, _| true);
    assert_eq!(
        presentation
            .rows
            .iter()
            .map(|row| row.key)
            .collect::<Vec<_>>(),
        keys
    );

    let mut foreign = Presentation::default();
    let mut input = read(&[], &activities).with_live_messages(&receipt);
    input.sources = TranscriptRevision::Child {
        identity: "first-child",
        evidence: "empty",
    };
    foreign.update_read(input, |_, _| true);
    let old_key = foreign.rows[0].key;
    let mut input = read(&timeline, &activities);
    input.sources = TranscriptRevision::Child {
        identity: "other-child",
        evidence: "committed",
    };
    input.stream = TranscriptRevision::Canonical(1);
    foreign.update_read(input, |_, _| true);
    assert_ne!(foreign.rows[0].key, old_key);
}
