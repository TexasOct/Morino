//! Recorded producer ordering through the public Pi decoder and domain reducer.
//! This is an offline compatibility control, not exact producer-ID handoff proof.
use octarium_domain::{
    ConversationState, HistoryApplyMode, TimelineItem,
    session::{
        conversation::ConversationPhase,
        history::SessionEntryKind,
        message::{MessageRole, NormalizedMessage},
        projection::ConversationSnapshot,
    },
};
use octarium_pi::{
    history::entry::decode_history_batch,
    protocol::{DecodedRecord, decode_record},
};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("../fixtures/pi_window_lifecycle.json"))
        .expect("valid sanitized Pi recording")
}

fn apply(state: &mut ConversationState, raw: Value) {
    let DecodedRecord::Event(event) = decode_record(raw) else {
        panic!("recording must contain an event")
    };
    state.apply(*event);
}

fn messages(state: &ConversationState) -> Vec<&NormalizedMessage> {
    state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => Some(message),
            _ => None,
        })
        .collect()
}

#[test]
fn recorded_message_end_and_settlement_retain_bodies_until_delayed_history() {
    let recorded = fixture();
    let events = recorded["events"].as_array().expect("events");
    assert!(events.iter().all(|event| event["type"] != "entry_appended"));
    let mut state = ConversationState::default();
    for event in events {
        apply(&mut state, event.clone());
        // Even terminal producer events are not native persistence receipts.
        assert!(state.history_entries.is_empty());
        assert!(state.last_entry_id.is_none());
        assert!(state.leaf_id.is_none());
        assert!(
            messages(&state)
                .iter()
                .all(|message| message.source_entry_id.is_none())
        );
    }
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert!(state.streaming.is_none());
    let ended = messages(&state)
        .iter()
        .map(|message| message.raw.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        ended.len(),
        4,
        "user, assistant call, tool result, assistant answer"
    );
    assert!(
        state
            .timeline
            .iter()
            .any(|item| matches!(item, TimelineItem::Message(_)))
    );

    // Retained observations must carry the only available ended bodies, even
    // when no native entry has become observable yet.
    let mut adopted = ConversationState::default();
    adopted.replace_observation(ConversationSnapshot::from(&state));
    adopted.apply_history_batch(
        decode_history_batch(json!({"entries":[]})),
        HistoryApplyMode::Incremental,
    );
    assert_eq!(
        messages(&adopted)
            .iter()
            .map(|message| &message.raw)
            .collect::<Vec<_>>(),
        ended.iter().collect::<Vec<_>>()
    );
    assert!(adopted.history_entries.is_empty());

    // The recording contains a later canonical read. Only this decoder supplies
    // native entry IDs; legacy opaque raw equality still does the reconciliation.
    let canonical = decode_history_batch(recorded.clone());
    adopted.apply_history_batch(canonical.clone(), HistoryApplyMode::Incremental);
    let once = adopted.timeline.clone();
    assert_eq!(messages(&adopted).len(), ended.len());
    assert!(
        adopted
            .timeline
            .iter()
            .all(|item| !matches!(item, TimelineItem::Message(_)))
    );
    for (message, raw) in messages(&adopted).iter().zip(&ended) {
        assert_eq!(&message.raw, raw, "source body is not normalized away");
        assert!(message.source_entry_id.is_some());
    }
    assert_eq!(
        adopted.last_entry_id.as_deref(),
        recorded["leafId"].as_str()
    );
    assert_eq!(adopted.leaf_id.as_deref(), recorded["leafId"].as_str());
    assert_eq!(
        adopted.history_entries.len(),
        recorded["entries"].as_array().unwrap().len()
    );
    adopted.apply_history_batch(canonical, HistoryApplyMode::Incremental);
    assert_eq!(
        adopted.timeline, once,
        "repeated history must not duplicate bodies"
    );
}

#[test]
fn recorded_response_ids_are_late_opaque_facts_not_native_entry_ids() {
    let recorded = fixture();
    let events = recorded["events"].as_array().unwrap();
    let starts = events
        .iter()
        .filter(|event| event["type"] == "message_start" && event["message"]["role"] == "assistant")
        .collect::<Vec<_>>();
    let ends = events
        .iter()
        .filter(|event| event["type"] == "message_end" && event["message"]["role"] == "assistant")
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 2);
    assert_eq!(ends.len(), starts.len());
    assert!(
        starts
            .iter()
            .all(|event| event["message"].get("responseId").is_none())
    );
    let batch = decode_history_batch(recorded.clone());
    for event in ends {
        let response = event["message"]["responseId"]
            .as_str()
            .expect("late producer response ID");
        let DecodedRecord::Event(decoded) = decode_record(event.clone()) else {
            panic!("message end")
        };
        let octarium_pi::protocol::PiEvent::MessageEnd { message } = *decoded else {
            panic!("message end")
        };
        assert_eq!(message.role, MessageRole::Assistant);
        assert_eq!(message.raw.value()["responseId"], response);
        assert!(
            message.producer_message_id.is_none(),
            "unscoped provider ID is not yet promoted"
        );
        assert!(message.source_entry_id.is_none());
        let matches = batch
            .entries
            .iter()
            .filter_map(|entry| match &entry.kind {
                SessionEntryKind::Message(saved) if saved.raw == message.raw => {
                    Some((entry, saved))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let [(entry, saved)] = matches.as_slice() else {
            panic!("one saved raw correspondence")
        };
        assert_eq!(saved.source_entry_id, entry.meta.id);
        assert_ne!(entry.meta.id.as_deref(), Some(response));
        assert!(saved.producer_message_id.is_none());
    }
}
