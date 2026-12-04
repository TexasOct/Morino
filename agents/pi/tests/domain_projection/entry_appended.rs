use octarium_domain::{
    ConversationState, HistoryApplyMode, TimelineItem,
    session::{conversation::ConversationPhase, message::MessageRole},
};
use octarium_pi::{
    history::entry::decode_history_batch,
    protocol::{DecodedRecord, decode_record},
};
use serde_json::{Value, json};

fn apply(state: &mut ConversationState, raw: Value) {
    let DecodedRecord::Event(event) = decode_record(raw) else {
        panic!("expected an event")
    };
    state.apply(*event);
}

fn append(state: &mut ConversationState, entry: Value) {
    apply(state, json!({"type":"entry_appended","entry":entry}));
}

fn messages(state: &ConversationState) -> Vec<String> {
    state
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                Some(message.plain_text())
            }
            _ => None,
        })
        .collect()
}

fn notice(id: &str, display: bool) -> Value {
    json!({"type":"custom_message","id":id,"parentId":"previous","timestamp":"2026-10-27T00:00:00Z",
        "customType":"subagent_supervisor_request","display":display,"content":"Exact request\n  detail",
        "details":{"requestId":"request-1","runId":"run-1","expectsReply":true,"requestBody":"Exact request\n  detail"}})
}

#[test]
fn entry_appended_custom_messages_preserve_recent_types_body_details_and_visibility() {
    for custom_type in [
        "subagent-notify",
        "subagent-incremental-child-notify",
        "jev-agents",
        "subagent_supervisor_request",
        "subagent_control_notice",
        "pi-crew-subagent-notification",
        "subagent_steering_notice",
        "subagent-compaction-resume",
        "crew-steer",
    ] {
        for display in [true, false] {
            let mut state = ConversationState::default();
            let mut entry = notice("notice", display);
            entry["customType"] = json!(custom_type);
            append(&mut state, entry.clone());
            assert_eq!(state.history_entries.len(), 1, "{custom_type}");
            assert_eq!(state.history_entries[0].raw, entry);
            assert!(
                !state
                    .timeline
                    .iter()
                    .any(|i| matches!(i, TimelineItem::Unknown(_))),
                "{custom_type}"
            );
            if display {
                assert_eq!(messages(&state), ["Exact request\n  detail"]);
                let TimelineItem::HistoryMessage(message) = &state.timeline[0] else {
                    panic!("expected a committed message")
                };
                assert_eq!(message.role, MessageRole::Custom(custom_type.into()));
                assert_eq!(message.details, Some(entry["details"].clone().into()));
            } else {
                assert!(state.timeline.is_empty());
                assert_eq!(state.hidden_history_entries.len(), 1);
            }
            assert!(
                state.activities.is_empty(),
                "no invented activity identity or reply authority"
            );
        }
    }
}

#[test]
fn entry_appended_does_not_end_stream_or_advance_history_cursor_or_leaf() {
    let mut state = ConversationState::default();
    state.apply_history_batch(
        decode_history_batch(json!({"leafId":"confirmed-leaf","entries":[
        {"type":"usage","id":"confirmed"}]})),
        HistoryApplyMode::Full,
    );
    apply(
        &mut state,
        json!({"type":"message_start","message":{"role":"assistant","content":"in flight"}}),
    );
    let stream = state.streaming.clone();
    append(&mut state, notice("notice", true));
    assert_eq!(state.phase, ConversationPhase::Streaming);
    assert_eq!(
        state.streaming.as_ref().unwrap().blocks,
        stream.unwrap().blocks
    );
    assert_eq!(state.last_entry_id.as_deref(), Some("confirmed"));
    assert_eq!(state.leaf_id.as_deref(), Some("confirmed-leaf"));
    assert_eq!(messages(&state), ["Exact request\n  detail"]);
}

#[test]
fn entry_appended_deduplicates_ids_and_confirmed_history_orders_missing_predecessors() {
    let mut state = ConversationState::default();
    state.apply_history_batch(
        decode_history_batch(json!({"leafId":"root","entries":[{"type":"usage","id":"root"}]})),
        HistoryApplyMode::Full,
    );
    let entry = notice("notice", true);
    append(&mut state, entry.clone());
    append(&mut state, entry.clone());
    assert_eq!(messages(&state).len(), 1);
    let answer = json!({"type":"message","id":"answer","message":{"role":"assistant","content":"predecessor","timestamp":1}});
    let batch = json!({"leafId":"notice","entries":[answer,entry]});
    state.apply_history_batch(
        decode_history_batch(batch.clone()),
        HistoryApplyMode::Incremental,
    );
    assert_eq!(messages(&state), ["predecessor", "Exact request\n  detail"]);
    assert_eq!(state.last_entry_id.as_deref(), Some("notice"));
    assert_eq!(
        state
            .history_entries
            .iter()
            .filter_map(|e| e.id.as_deref())
            .collect::<Vec<_>>(),
        ["root", "answer", "notice"]
    );
    append(&mut state, entry.clone());
    state.apply_history_batch(decode_history_batch(batch), HistoryApplyMode::Incremental);
    assert_eq!(messages(&state).len(), 2);
    assert_eq!(state.history_entries.len(), 3);
    state.apply_history_batch(
        decode_history_batch(json!({"leafId":"notice","entries":[
        {"type":"usage","id":"root"},answer,entry]})),
        HistoryApplyMode::Full,
    );
    assert_eq!(messages(&state), ["predecessor", "Exact request\n  detail"]);
}

#[test]
fn entry_appended_distinct_ids_with_identical_content_are_not_merged() {
    let mut state = ConversationState::default();
    append(&mut state, notice("first", true));
    append(&mut state, notice("second", true));
    assert_eq!(
        messages(&state),
        ["Exact request\n  detail", "Exact request\n  detail"]
    );
    assert_eq!(state.history_entries.len(), 2);
}

#[test]
fn entry_appended_and_message_end_reconcile_without_losing_hidden_source() {
    for display in [true, false] {
        let mut state = ConversationState::default();
        let entry = notice("notice", display);
        let mut live = entry.clone();
        live.as_object_mut().unwrap().remove("id");
        live.as_object_mut().unwrap().remove("parentId");
        live["role"] = json!("custom");
        live.as_object_mut().unwrap().remove("type");
        apply(&mut state, json!({"type":"message_end","message":live}));
        append(&mut state, entry.clone());
        assert_eq!(messages(&state).len(), usize::from(display));
        if !display {
            assert!(
                state.hidden_live_messages.is_empty(),
                "committed hidden message replaces its live copy"
            );
            assert_eq!(state.hidden_history_entries.len(), 1);
        }
        state.apply_history_batch(
            decode_history_batch(json!({"entries":[entry],"leafId":"notice"})),
            HistoryApplyMode::Full,
        );
        assert_eq!(messages(&state).len(), usize::from(display));
    }
}

#[test]
fn entry_appended_context_edits_are_context_metadata_not_history_deletion() {
    let mut state = ConversationState::default();
    let answer = json!({"type":"message","id":"answer","message":{"role":"assistant","content":"original history"}});
    append(&mut state, answer);
    let edit = json!({"type":"context_edit","id":"edit","targetId":"answer","replacement":null});
    append(&mut state, edit.clone());
    assert_eq!(messages(&state), ["original history"]);
    assert_eq!(
        state.hidden_history_entries.as_slice(),
        [octarium_domain::session::history::HistoryRaw::from(edit)]
    );
    assert_eq!(state.history_entries.len(), 2);
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert!(state.streaming.is_none());
    assert!(
        !state
            .timeline
            .iter()
            .any(|i| matches!(i, TimelineItem::Unknown(_)))
    );
}

#[test]
fn entry_appended_pending_survives_snapshot_adoption_and_stale_full_history() {
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        let mut source = ConversationState::default();
        source.apply_history_batch(
            decode_history_batch(json!({"entries":[{"type":"usage","id":"root"}],"leafId":"root"})),
            HistoryApplyMode::Full,
        );
        append(&mut source, notice("newer", true));
        let mut state = ConversationState::default();
        state.replace_observation((&source).into());
        state.apply_history_batch(
            decode_history_batch(json!({"entries":[{"type":"usage","id":"root"}],"leafId":"root"})),
            mode,
        );
        assert_eq!(messages(&state), ["Exact request\n  detail"]);
        assert_eq!(state.last_entry_id.as_deref(), Some("root"));
        state.apply_history_batch(
            decode_history_batch(json!({"entries":[notice("newer",true)],"leafId":"newer"})),
            HistoryApplyMode::Incremental,
        );
        assert_eq!(messages(&state), ["Exact request\n  detail"]);
        assert_eq!(state.last_entry_id.as_deref(), Some("newer"));
        assert_eq!(state.history_entries.len(), 2);
        assert!(
            octarium_domain::ConversationSnapshot::from(&state)
                .pending_appended_entries
                .is_empty()
        );
    }
}

#[test]
fn entry_appended_response_order_wins_over_provisional_observation_order() {
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        let mut state = ConversationState::default();
        let mut a = notice("a", true);
        a["content"] = json!("a");
        let mut b = notice("b", true);
        b["content"] = json!("b");
        append(&mut state, b.clone());
        append(&mut state, a.clone());
        state.apply_history_batch(
            decode_history_batch(json!({"entries":[a,b],"leafId":"b"})),
            mode,
        );
        assert_eq!(messages(&state), ["a", "b"]);
        assert_eq!(state.history_entries.len(), 2);
    }
}

#[test]
fn entry_appended_confirmed_replay_keeps_unmatched_live_on_both_sides_of_an_append() {
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        let mut state = ConversationState::default();
        let first = json!({"role":"assistant","content":"first","timestamp":1});
        apply(&mut state, json!({"type":"message_end","message":first}));
        apply(
            &mut state,
            json!({"type":"message_end","message":{"role":"assistant","content":"middle","timestamp":2}}),
        );
        let entry = notice("committed", true);
        append(&mut state, entry.clone());
        apply(
            &mut state,
            json!({"type":"message_end","message":{"role":"assistant","content":"tail","timestamp":3}}),
        );
        state.apply_history_batch(decode_history_batch(json!({"entries":[{"type":"message","id":"first","message":first},entry],"leafId":"committed"})), mode);
        assert_eq!(
            messages(&state),
            ["first", "middle", "Exact request\n  detail", "tail"]
        );
    }
}

#[test]
fn entry_appended_marker_ownership_is_exact_not_an_id_prefix() {
    let mut state = ConversationState::default();
    state.apply_history_batch(decode_history_batch(json!({"entries":[{"type":"model_change","id":"a:b","provider":"p","modelId":"m"}],"leafId":"a:b"})), HistoryApplyMode::Full);
    append(
        &mut state,
        json!({"type":"thinking_level_change","id":"a","thinkingLevel":"high"}),
    );
    state.apply_history_batch(
        decode_history_batch(json!({"entries":[],"leafId":"a:b"})),
        HistoryApplyMode::Incremental,
    );
    let ids = state
        .timeline
        .iter()
        .filter_map(|i| match i {
            TimelineItem::Marker(m) => Some(m.id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(ids, ["a:b:model", "a:thinking"]);
}

#[test]
fn entry_appended_reverse_similar_message_without_source_identity_is_not_guessed_as_echo() {
    let mut state = ConversationState::default();
    append(&mut state, notice("committed", true));
    apply(
        &mut state,
        json!({"type":"message_end","message":{"role":"custom","customType":"subagent_supervisor_request","display":true,"content":"Exact request\n  detail"}}),
    );
    assert_eq!(
        messages(&state).len(),
        2,
        "same prose does not establish correspondence for an independent later message"
    );
}

#[test]
fn entry_appended_context_replacement_unknown_shapes_are_not_silently_hidden() {
    for entry in [
        json!({"type":"context_edit","id":"missing","targetId":"answer"}),
        json!({"type":"context_edit","id":"bad-target","targetId":42,"replacement":null}),
        json!({"type":"context_edit","id":"empty-target","targetId":"  ","replacement":null}),
    ] {
        let mut state = ConversationState::default();
        append(&mut state, entry.clone());
        assert!(matches!(&state.timeline[0], TimelineItem::Unknown(item) if item.raw == entry));
    }
    for replacement in [
        json!({}),
        json!({"role":"future","content":"preserve"}),
        json!(42),
        json!("text"),
        json!([]),
    ] {
        let mut state = ConversationState::default();
        let entry = json!({"type":"context_edit","id":"edit","targetId":"answer","replacement":replacement});
        append(&mut state, entry.clone());
        assert!(matches!(&state.timeline[0], TimelineItem::Unknown(item) if item.raw == entry));
        assert!(state.hidden_history_entries.is_empty());
    }
}

#[test]
fn entry_appended_hidden_pending_is_retained_once_across_stale_and_confirmed_history() {
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        let mut state = ConversationState::default();
        let entry = notice("hidden", false);
        append(&mut state, entry.clone());
        for _ in 0..3 {
            state.apply_history_batch(
                decode_history_batch(json!({"entries":[],"leafId":null})),
                mode,
            );
            assert_eq!(state.hidden_history_entries.len(), 1);
        }
        state.apply_history_batch(
            decode_history_batch(json!({"entries":[entry],"leafId":"hidden"})),
            HistoryApplyMode::Incremental,
        );
        assert_eq!(state.hidden_history_entries.len(), 1);
        assert_eq!(state.history_entries.len(), 1);
        assert_eq!(state.last_entry_id.as_deref(), Some("hidden"));
    }
}

#[test]
fn entry_appended_full_history_settles_existing_plain_tool_observation() {
    for error in [false, true] {
        let mut state = ConversationState::default();
        apply(
            &mut state,
            json!({"type":"tool_execution_start","toolCallId":"call","toolName":"bash","args":{}}),
        );
        append(&mut state, notice("notice", true));
        state.apply_history_batch(decode_history_batch(json!({"entries":[
            {"type":"message","id":"result","message":{"role":"toolResult","toolCallId":"call","toolName":"bash","isError":error,"content":"result"}},notice("notice",true)],"leafId":"notice"})), HistoryApplyMode::Full);
        assert_eq!(
            state.activities["call"].state,
            if error {
                octarium_domain::ActivityState::Failed
            } else {
                octarium_domain::ActivityState::Succeeded
            }
        );
    }
}

#[test]
fn entry_appended_unknown_entry_is_preserved_and_malformed_envelope_stays_unknown() {
    let mut state = ConversationState::default();
    let entry = json!({"type":"future-entry","id":"future","extra":{"keep":[1,2]}});
    append(&mut state, entry.clone());
    assert!(matches!(&state.timeline[0], TimelineItem::Unknown(item) if item.raw == entry));
    assert_eq!(state.history_entries.len(), 1);
    for raw in [
        json!({"type":"entry_appended"}),
        json!({"type":"entry_appended","entry":null}),
        json!({"type":"entry_appended","entry":[]}),
        json!({"type":"entry_appended","entry":{"type":"custom","id":""}}),
        json!({"type":"entry_appended","entry":{"type":42,"id":"bad"}}),
        json!({"type":"entry_appended","entry":{"type":"custom"}}),
    ] {
        let mut state = ConversationState::default();
        apply(&mut state, raw.clone());
        assert!(matches!(&state.timeline[0], TimelineItem::Unknown(item) if item.raw == raw));
        assert!(state.history_entries.is_empty());
    }
}
