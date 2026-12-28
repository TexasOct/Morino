//! Ordering-authority controls: observation order is not a fabricated TurnId.
use serde_json::json;

use crate::session::{
    conversation::{HistoryApplyMode, MarkerKind, TimelineItem, TimelineMarker, TimelineSource},
    event::SessionEvent,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage, message_body_copies},
    projection::ConversationState,
};

fn message(role: MessageRole, id: &str, text: &str) -> NormalizedMessage {
    let mut message = NormalizedMessage::new(
        role,
        vec![ContentBlock::Text(text.into())],
        json!({"opaque-source": id}),
    );
    message.producer_message_id = Some(id.into());
    message
}

fn entry(id: &str, parent: Option<&str>, mut message: NormalizedMessage) -> SessionEntry {
    message.source_entry_id = Some(id.into());
    SessionEntry {
        meta: EntryMeta::new(Some(id.into()), parent.map(Into::into), None, json!({})),
        kind: SessionEntryKind::Message(message),
    }
}

fn batch(entries: Vec<SessionEntry>) -> HistoryBatch {
    HistoryBatch {
        leaf_id: entries.last().and_then(|entry| entry.meta.id.clone()),
        entries,
        usage: None,
        hooks: vec![],
        hook_retention: None,
    }
}

fn ids(state: &ConversationState) -> Vec<&str> {
    state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                message.producer_message_id.as_deref()
            }
            _ => None,
        })
        .collect()
}

#[test]
fn suffix_without_correspondence_does_not_invent_a_user_reply_relationship() {
    let mut state = ConversationState::default();
    let before = message(MessageRole::Assistant, "before", "same text");
    let after = message(MessageRole::Assistant, "after", "same text");
    let user = message(MessageRole::User, "user", "same text");
    for message in [before.clone(), after.clone()] {
        state.apply(SessionEvent::MessageEnd { message });
    }
    let original_sequences = state.timeline_sequences.clone();
    state.apply_history_batch(
        batch(vec![entry("u", None, user.clone())]),
        HistoryApplyMode::Incremental,
    );
    // This receipt supplies no successor identity/turn association. Equal text,
    // a User role and a later receipt do not authorize moving either live row.
    assert_eq!(ids(&state), ["before", "after", "user"]);
    assert_eq!(&state.timeline_sequences[..2], original_sequences);
    state.apply_history_batch(
        batch(vec![entry("u", None, user.clone())]),
        HistoryApplyMode::Incremental,
    );
    assert_eq!(ids(&state), ["before", "after", "user"]);
    let mut adopted = ConversationState::default();
    adopted.replace_observation((&state).into());
    // Only this ordered history supplies the missing relation. Both unmatched
    // live sides survive; exact raw/source correspondence prevents duplicates.
    adopted.apply_history_batch(
        batch(vec![
            entry("b", None, before),
            entry("u", Some("b"), user),
            entry("a", Some("u"), after),
        ]),
        HistoryApplyMode::Full,
    );
    assert_eq!(ids(&adopted), ["before", "user", "after"]);
    assert_eq!(adopted.timeline.len(), 3);
}

#[test]
fn cold_history_keeps_append_order_without_fabricating_local_sequences() {
    let entries = vec![
        entry("a", None, message(MessageRole::Assistant, "a", "identical")),
        entry("b", Some("a"), message(MessageRole::User, "b", "identical")),
        entry(
            "c",
            Some("b"),
            message(MessageRole::Assistant, "c", "identical"),
        ),
    ];
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        let mut state = ConversationState::default();
        state.apply_history_batch(batch(entries.clone()), mode);
        assert_eq!(ids(&state), ["a", "b", "c"]);
        assert_eq!(state.timeline_sequences, [None, None, None]);
        state.apply_history_batch(batch(entries.clone()), HistoryApplyMode::Incremental);
        assert_eq!(ids(&state), ["a", "b", "c"]);
    }
}

/// Capturing order must never hold a second reference to a message payload.
/// A retained reference is what used to force `Arc::make_mut` to deep-copy the
/// whole message body on the next order write.
#[test]
fn order_capture_keeps_no_payload_reference() {
    let mut state = ConversationState::default();
    let live = message(MessageRole::Assistant, "live", "long assistant body");
    state.apply(SessionEvent::MessageEnd {
        message: live.clone(),
    });
    // A published snapshot holds the same allocation.
    let snapshot = live.clone();
    let before = snapshot.payload_refs();
    {
        let capture = state.capture_timeline_order();
        assert_eq!(
            snapshot.payload_refs(),
            before,
            "capture must not clone timeline payloads"
        );
        drop(capture);
    }
    assert_eq!(snapshot.payload_refs(), before);
}

/// Restoring an unchanged order must leave a shared payload shared: no
/// copy-on-write, and therefore no body copy, for the row it already matched.
#[test]
fn order_restore_does_not_copy_a_payload_that_keeps_its_order() {
    let mut state = ConversationState::default();
    let live = message(MessageRole::Assistant, "live", "long assistant body");
    state.apply(SessionEvent::MessageEnd {
        message: live.clone(),
    });
    let sequence = state.timeline_sequences[0];
    assert!(sequence.is_some());
    // The state's own handle is the one a later order write would copy, so the
    // snapshot has to share exactly that allocation.
    let TimelineItem::Message(owned) = &state.timeline[0] else {
        panic!("live message retained");
    };
    let snapshot = owned.clone();
    let before = snapshot.payload_refs();
    assert!(before > 1);
    let capture = state.capture_timeline_order();
    state.restore_timeline_order(&capture);
    assert_eq!(state.timeline_sequences[0], sequence);
    assert_eq!(
        snapshot.payload_refs(),
        before,
        "an unchanged order must not copy the shared payload"
    );
    let TimelineItem::Message(current) = &state.timeline[0] else {
        panic!("live message retained");
    };
    assert!(current.shares_payload_with(&snapshot));
}

/// Two prior rows can own the same producer identity. Neither may lend its
/// order, and the single-match rule must not silently pick one.
#[test]
fn duplicated_identity_lends_no_order_from_either_row() {
    let mut state = ConversationState::default();
    let first = message(MessageRole::Assistant, "dup", "first body");
    let second = message(MessageRole::Assistant, "dup", "second body");
    for message in [first, second] {
        state.apply(SessionEvent::MessageEnd { message });
    }
    assert_eq!(state.timeline.len(), 2);
    let capture = state.capture_timeline_order();
    // A history row that reuses the same producer identity but a fresh entry ID.
    let mut replay = message(MessageRole::Assistant, "dup", "third body");
    replay.source_entry_id = Some("entry-1".into());
    let mut probe = ConversationState {
        timeline: vec![TimelineItem::HistoryMessage(replay)],
        timeline_sequences: vec![None],
        ..ConversationState::default()
    };
    probe.restore_timeline_order(&capture);
    let TimelineItem::HistoryMessage(restored) = &probe.timeline[0] else {
        panic!("history row retained");
    };
    assert_eq!(
        restored.observation_sequence, None,
        "an ambiguous identity must not inherit order from either row"
    );
    assert_eq!(probe.timeline_sequences, [None]);
}

/// Either identifier may anchor a message: a retained live row and an incoming
/// history row often share only one of the two.
#[test]
fn either_source_identity_reattaches_order() {
    let mut state = ConversationState::default();
    let mut live = message(MessageRole::Assistant, "producer-1", "body");
    live.source_entry_id = Some("entry-1".into());
    state.apply(SessionEvent::MessageEnd { message: live });
    let expected = state.timeline_sequences[0];
    let TimelineItem::Message(owned) = &state.timeline[0] else {
        panic!("live message retained");
    };
    let expected_observation = owned.observation_sequence;
    assert!(expected_observation.is_some());
    let capture = state.capture_timeline_order();
    // Same entry ID, no producer identity on the incoming row.
    let mut replay = message(MessageRole::Assistant, "unused", "body");
    replay.producer_message_id = None;
    replay.source_entry_id = Some("entry-1".into());
    assert_eq!(replay.observation_sequence, None);
    let mut probe = ConversationState {
        timeline: vec![TimelineItem::HistoryMessage(replay)],
        timeline_sequences: vec![None],
        ..ConversationState::default()
    };
    probe.restore_timeline_order(&capture);
    assert_eq!(probe.timeline_sequences, [expected]);
    let TimelineItem::HistoryMessage(restored) = &probe.timeline[0] else {
        panic!("history row retained");
    };
    assert_eq!(restored.observation_sequence, expected_observation);
}

/// A marker keeps its local sequence through identity alone, without any
/// structural comparison of its retained payload.
#[test]
fn marker_identity_reattaches_its_sequence() {
    let mut state = ConversationState::default();
    let marker = TimelineMarker {
        id: "marker-1".into(),
        kind: MarkerKind::ModelChange,
        title: "title".into(),
        detail: None,
        state: None,
        raw: None,
        source: TimelineSource::Live,
    };
    state.timeline = vec![TimelineItem::Marker(marker.clone())];
    state.timeline_sequences = vec![Some(7)];
    let capture = state.capture_timeline_order();
    let mut replacement = marker;
    replacement.title = "retitled".into();
    let mut probe = ConversationState {
        timeline: vec![TimelineItem::Marker(replacement)],
        timeline_sequences: vec![None],
        ..ConversationState::default()
    };
    probe.restore_timeline_order(&capture);
    assert_eq!(probe.timeline_sequences, [Some(7)]);
}

/// Reapplying history while a presentation snapshot still holds the timeline
/// must not copy a single message body. Capturing order used to clone every
/// timeline row, which made every later order write copy-on-write the payload.
#[test]
fn reapplying_history_with_a_retained_snapshot_copies_no_message_body() {
    // Fresh entries per apply: a production batch is decoded per read, never
    // handed over twice.
    fn entries() -> Vec<SessionEntry> {
        (0..64)
            .map(|index| {
                let id = format!("entry-{index}");
                let mut message =
                    message(MessageRole::Assistant, &format!("producer-{index}"), "body");
                message.source_entry_id = Some(id.clone());
                SessionEntry {
                    meta: EntryMeta::new(Some(id), None, None, json!({})),
                    kind: SessionEntryKind::Message(message),
                }
            })
            .collect()
    }
    let mut state = ConversationState::default();
    state.apply_history_batch(batch(entries()), HistoryApplyMode::Full);
    assert_eq!(state.timeline.len(), 64);
    // A published snapshot retains the same payload allocations.
    let snapshot = state.timeline.clone();
    assert_eq!(snapshot.len(), 64);
    let before = message_body_copies();
    state.apply_history_batch(batch(entries()), HistoryApplyMode::Incremental);
    state.apply_history_batch(batch(entries()), HistoryApplyMode::Full);
    assert_eq!(
        message_body_copies(),
        before,
        "order bookkeeping copied a message body that a snapshot also holds"
    );
}

#[test]
fn client_message_id_serde_optional_and_inherited_on_history_reconcile() {
    let original = message(MessageRole::User, "legacy-user", "hello");
    assert_eq!(original.client_message_id, None);
    let mut encoded = serde_json::to_value(&original).unwrap();
    assert!(
        encoded.get("client_message_id").is_none(),
        "None client_message_id must be omitted from serialized JSON"
    );
    encoded.as_object_mut().unwrap().remove("client_message_id");
    let decoded: NormalizedMessage = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded.client_message_id, None);

    let mut live = message(MessageRole::User, "live-user", "hello im");
    live.client_message_id = Some("local-42".into());
    let mut state = ConversationState::default();
    state.apply(SessionEvent::MessageEnd {
        message: live.clone(),
    });

    let mut saved = message(MessageRole::User, "live-user", "hello im");
    saved.client_message_id = None;
    state.apply_history_batch(
        batch(vec![entry("entry-42", None, saved)]),
        HistoryApplyMode::Incremental,
    );
    assert_eq!(state.timeline.len(), 1);
    match &state.timeline[0] {
        TimelineItem::HistoryMessage(msg) => {
            assert_eq!(msg.client_message_id.as_deref(), Some("local-42"));
        }
        other => panic!("expected history message, got {other:?}"),
    }
}

#[test]
fn mid_turn_appended_user_is_stamped_while_idle_pending_user_stays_unsequenced() {
    // 1. Live appended visible User message arriving mid-turn gets a sequence
    //    strictly after the active streaming observation.
    let mut mid_turn = ConversationState::default();
    mid_turn.apply(SessionEvent::MessageStart {
        message: message(MessageRole::Assistant, "step-1", "working"),
    });
    let assistant_seq = mid_turn
        .streaming
        .as_ref()
        .and_then(|s| s.message.as_ref())
        .and_then(|m| m.observation_sequence)
        .expect("streaming assistant has observation sequence");
    mid_turn.apply_appended_entry(entry(
        "steer-user",
        None,
        message(MessageRole::User, "steer-user", "redirect"),
    ));
    let steer_seq = mid_turn.timeline_sequences[0].expect("mid-turn user must be stamped");
    assert!(
        steer_seq > assistant_seq,
        "steer_seq={steer_seq} must follow assistant_seq={assistant_seq}"
    );

    // 2. An initial idle User prompt appended before streaming stays None and
    //    must NOT be stamped with a late sequence when replayed as pending
    //    during apply_history_batch while streaming is active.
    let mut idle = ConversationState::default();
    let initial_user = entry(
        "initial-user",
        None,
        message(MessageRole::User, "initial-user", "hello"),
    );
    idle.apply_appended_entry(initial_user);
    assert_eq!(idle.timeline_sequences, [None]);
    idle.apply(SessionEvent::MessageStart {
        message: message(MessageRole::Assistant, "reply", "hi"),
    });
    idle.apply_history_batch(batch(vec![]), HistoryApplyMode::Incremental);
    let user_index = idle
        .timeline
        .iter()
        .position(|item| {
            matches!(
                item,
                TimelineItem::HistoryMessage(m) if m.role == MessageRole::User
            )
        })
        .expect("pending user entry remains in timeline");
    assert_eq!(
        idle.timeline_sequences[user_index], None,
        "replaying pending idle user entry during streaming must not stamp a late sequence"
    );
}
