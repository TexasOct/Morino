//! Event-driven ended-message history observation, without polling or identity guesses.
use serde_json::Value;

use super::*;
use crate::{domain::TimelineItem, pi::protocol::DecodedRecord};

fn message_event(
    key: &octarium_api::SessionKey,
    generation: u64,
    kind: &str,
    message: &Value,
) -> RuntimeEvent {
    let DecodedRecord::Event(decoded) =
        crate::pi::protocol::decode_record(serde_json::json!({"type":kind,"message":message}))
    else {
        panic!("message event")
    };
    event(key, generation, *decoded)
}

fn text_delta_event(key: &octarium_api::SessionKey, generation: u64, text: &str) -> RuntimeEvent {
    let DecodedRecord::Event(decoded) = crate::pi::protocol::decode_record(
        serde_json::json!({"type":"message_update","assistantMessageEvent":{
            "type":"text_delta","contentIndex":0,"delta":text
        }}),
    ) else {
        panic!("message update event")
    };
    event(key, generation, *decoded)
}

fn ended_message(text: &str) -> Value {
    serde_json::json!({"role":"assistant","content":text})
}

fn entry(id: &str, text: &str) -> Value {
    serde_json::json!({
        "type":"message",
        "id":id,
        "parentId":"root",
        "message":{"role":"assistant","content":text},
    })
}

/// Every visible body with the canonical identity the projection actually adopted.
fn body_rows(h: &Harness, key: &octarium_api::SessionKey) -> Vec<(String, Option<String>)> {
    h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Message(message) | TimelineItem::HistoryMessage(message) => {
                Some((message.plain_text(), message.source_entry_id.clone()))
            }
            _ => None,
        })
        .collect()
}

fn last_entries_command(h: &Harness) -> Value {
    h.trace
        .lock()
        .unwrap()
        .commands
        .iter()
        .rev()
        .find(|(_, _, command)| command["type"] == "get_entries")
        .expect("issued get_entries command")
        .2
        .clone()
}

fn empty_entries() -> Value {
    serde_json::json!({"entries":[],"leafId":null})
}

#[test]
fn ended_message_observes_once_without_adopting_identity_or_moving_custody() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let reads = h.command_count("get_entries");
    assert!(reads >= 1, "bootstrap history read is real");

    deliver(
        &mut h,
        vec![
            message_event(
                &key,
                generation,
                "message_start",
                &serde_json::json!({"role":"assistant","content":[]}),
            ),
            text_delta_event(&key, generation, "partial"),
        ],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads,
        "live start and update are not history evidence"
    );
    // Start/update naturally move the runtime out of Starting. Take the
    // pre-end baseline after them, so the end comparison is about MessageEnd.
    let before = public_snapshot(&mut h, &key);

    deliver(
        &mut h,
        vec![message_event(
            &key,
            generation,
            "message_end",
            &ended_message("ended body"),
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "one ended message asks for one history observation"
    );
    let read = h.issued("get_entries");
    let command = last_entries_command(&h);
    assert_eq!(command["type"], "get_entries");
    assert!(
        command.get("since").is_none(),
        "no confirmed cursor means Head observation"
    );

    let observed = public_snapshot(&mut h, &key);
    assert_eq!(
        observed.conversation.last_entry_id, before.conversation.last_entry_id,
        "an ended body is not canonical entry identity"
    );
    assert_eq!(observed.settings.context, before.settings.context);
    assert!(!observed.settings.pending);
    assert_eq!(observed.settings.operation, before.settings.operation);
    assert_eq!(observed.runtime, before.runtime);
    assert_eq!(
        body_rows(&h, &key),
        vec![("ended body".into(), None)],
        "the ended body remains readable and has no native id"
    );

    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &read,
            "get_entries",
            true,
            Some(empty_entries()),
            None,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "an empty observation does not schedule a timer or another read"
    );
    assert_eq!(
        body_rows(&h, &key),
        vec![("ended body".into(), None)],
        "an empty observation never deletes a readable ended body"
    );
    let after_empty = public_snapshot(&mut h, &key);
    assert_eq!(
        after_empty.conversation.last_entry_id,
        before.conversation.last_entry_id
    );
}

#[test]
fn termination_events_coalesce_and_reanchor_the_single_followup() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let observation = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let reads = h.command_count("get_entries");

    deliver(
        &mut h,
        vec![message_event(
            &key,
            generation,
            "message_end",
            &ended_message("first ended"),
        )],
    );
    assert_eq!(h.command_count("get_entries"), reads + 1);
    let first_read = h.issued("get_entries");

    // Every terminal event still runs, but the held read owns one merged obligation.
    deliver(
        &mut h,
        vec![
            message_event(
                &key,
                generation,
                "message_end",
                &ended_message("second ended"),
            ),
            event(&key, generation, crate::pi::protocol::PiEvent::AgentSettled),
            event(&key, generation, crate::pi::protocol::PiEvent::AgentSettled),
        ],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "N terminal events while one read is in flight add no second in-flight read"
    );
    assert_eq!(
        body_rows(&h, &key),
        vec![("first ended".into(), None), ("second ended".into(), None),],
        "both ended bodies remain readable while the read is held"
    );

    // The first receipt confirms only the first entry and consumes the merged bit.
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &first_read,
            "get_entries",
            true,
            Some(history(
                serde_json::json!([entry("a1", "first ended")]),
                "a1",
            )),
            None,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 2,
        "one merged followup after the held receipt"
    );
    let followup = last_entries_command(&h);
    assert_eq!(
        followup.get("since").and_then(Value::as_str),
        Some("a1"),
        "the followup reanchors from the confirmed cursor, not the ended body"
    );
    assert_eq!(
        body_rows(&h, &key),
        vec![
            ("first ended".into(), Some("a1".into())),
            ("second ended".into(), None),
        ],
        "canonical adoption replaces one live row instead of adding a duplicate"
    );

    let followup = h.issued("get_entries");
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &followup,
            "get_entries",
            true,
            Some(history(
                serde_json::json!([entry("a2", "second ended")]),
                "a2",
            )),
            None,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 2,
        "an authoritative followup needs no further read"
    );
    let settled = projection_equivalence(&mut h, &key, &observation.subscription);
    assert_eq!(settled.conversation.last_entry_id.as_deref(), Some("a2"));
    assert_eq!(
        body_rows(&h, &key),
        vec![
            ("first ended".into(), Some("a1".into())),
            ("second ended".into(), Some("a2".into())),
        ],
        "each body has exactly one canonical row"
    );

    // A repeated old receipt cannot replay history or move the cursor backwards.
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &first_read,
            "get_entries",
            true,
            Some(history(
                serde_json::json!([entry("a1", "first ended")]),
                "a1",
            )),
            None,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 2,
        "a repeated old receipt sends no read"
    );
    let repeated = public_snapshot(&mut h, &key);
    assert_eq!(repeated.conversation.last_entry_id.as_deref(), Some("a2"));
    assert_eq!(
        body_rows(&h, &key),
        vec![
            ("first ended".into(), Some("a1".into())),
            ("second ended".into(), Some("a2".into())),
        ],
        "a repeated old receipt neither duplicates nor deletes ended bodies"
    );
}

#[test]
fn empty_read_then_repeated_settlement_never_rearms_history_observation() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let reads = h.command_count("get_entries");

    deliver(
        &mut h,
        vec![message_event(
            &key,
            generation,
            "message_end",
            &ended_message("awaiting canonical"),
        )],
    );
    let first = h.issued("get_entries");
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &first,
            "get_entries",
            true,
            Some(empty_entries()),
            None,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "an empty reply alone does not schedule a timer read"
    );

    deliver(
        &mut h,
        vec![
            event(&key, generation, crate::pi::protocol::PiEvent::AgentSettled),
            event(&key, generation, crate::pi::protocol::PiEvent::AgentSettled),
        ],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "a settled observation is not an ended message and does not rearm"
    );
    assert!(
        !h.worker
            .state
            .history
            .history_refresh
            .contains(&key.session),
        "settlement leaves no coalesced history obligation behind"
    );
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session)
    );
    assert_eq!(
        body_rows(&h, &key),
        vec![("awaiting canonical".into(), None)],
        "the ended body stays readable without a further observation"
    );
}

#[test]
fn settlement_while_ended_read_is_held_adds_no_observation() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let reads = h.command_count("get_entries");

    deliver(
        &mut h,
        vec![message_event(
            &key,
            generation,
            "message_end",
            &ended_message("held ended body"),
        )],
    );
    assert_eq!(h.command_count("get_entries"), reads + 1);
    let read = h.issued("get_entries");

    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            crate::pi::protocol::PiEvent::AgentSettled,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "a settle while the ended read is held sends no second read"
    );
    assert!(
        !h.worker
            .state
            .history
            .history_refresh
            .contains(&key.session),
        "the settlement is not a coalesced ended-history obligation"
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session)
    );

    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &read,
            "get_entries",
            true,
            Some(empty_entries()),
            None,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "an empty reply after a held settlement does not rearm"
    );

    deliver(
        &mut h,
        vec![
            event(&key, generation, crate::pi::protocol::PiEvent::AgentSettled),
            event(&key, generation, crate::pi::protocol::PiEvent::AgentSettled),
        ],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "repeated settlement after completion remains quiet"
    );
    assert_eq!(
        body_rows(&h, &key),
        vec![("held ended body".into(), None)],
        "the held ended body remains readable"
    );
}

/// A cursor already confirmed before `MessageEnd` makes the ended event observe
/// once and schedule no followup. This does not claim reverse-order exact-once:
/// the projection maps every live body to a message row, and raw reconciliation
/// only folds incoming history into live rows, so a canonical row confirmed
/// before the end can coexist with the live body until later reconciliation.
/// That duplicate remains open and is not asserted here.
#[test]
fn canonical_before_end_observes_once_without_claiming_reconciliation() {
    let (mut h, key, generation) = started_for_projection();
    let startup = startup_history(&mut h, &key, generation);
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &startup,
            "get_entries",
            true,
            Some(history(
                serde_json::json!([entry("a1", "already canonical")]),
                "a1",
            )),
            None,
        )],
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .as_deref(),
        Some("a1")
    );
    let reads = h.command_count("get_entries");

    deliver(
        &mut h,
        vec![message_event(
            &key,
            generation,
            "message_end",
            &ended_message("already canonical"),
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "the ended event still observes from the confirmed cursor"
    );
    let observed = last_entries_command(&h);
    assert_eq!(observed.get("since").and_then(Value::as_str), Some("a1"));

    let observed_read = h.issued("get_entries");
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &observed_read,
            "get_entries",
            true,
            Some(empty_entries()),
            None,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "already-confirmed canonical history does not trigger a needless followup"
    );
    let snapshot = public_snapshot(&mut h, &key);
    assert_eq!(snapshot.conversation.last_entry_id.as_deref(), Some("a1"));
}

#[test]
fn message_end_observation_is_fenced_by_preparation_release_and_generation() {
    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let reads = h.command_count("get_entries");

    // A bare attach leaves the runtime Starting, and preparation refuses a
    // Starting resource. Enter Running through the production AgentStart event.
    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            crate::pi::protocol::PiEvent::AgentStart,
        )],
    );

    deliver(
        &mut h,
        vec![message_event(
            &key,
            generation,
            "message_end",
            &ended_message("fenced ended body"),
        )],
    );
    assert_eq!(h.command_count("get_entries"), reads + 1);
    let old_read = h.issued("get_entries");

    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .prepare_workspace_switch(7)
        .unwrap();
    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            crate::pi::protocol::PiEvent::AgentSettled,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "a prepared workspace switch blocks a new ended-history observation"
    );

    deliver(
        &mut h,
        vec![RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation,
            kind: RuntimeEventKind::Exited { code: Some(0) },
        }],
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .lease(&key.session)
            .is_none(),
        "the actual exit released the runtime lease"
    );

    // The old receipt targets the released scope; it must not inject canonical rows.
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &old_read,
            "get_entries",
            true,
            Some(history(
                serde_json::json!([entry("late", "fenced ended body")]),
                "late",
            )),
            None,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "a stale receipt sends no read"
    );
    let fenced = public_snapshot(&mut h, &key);
    assert_eq!(fenced.conversation.last_entry_id, None);
    assert!(
        !body_rows(&h, &key)
            .iter()
            .any(|(_, source)| source.as_deref() == Some("late")),
        "the old receipt cannot adopt identity into the released scope"
    );
    assert_eq!(
        body_rows(&h, &key),
        vec![("fenced ended body".into(), None)],
        "release neither deletes nor rewrites readable ended custody"
    );

    deliver(
        &mut h,
        vec![message_event(
            &key,
            generation,
            "message_end",
            &ended_message("stale generation end"),
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "a stale-generation terminal event never observes history"
    );
}

/// A body saved after its own read went empty is not re-observed on settle or
/// start. Only a later applied `MessageEnd` observes again, from the unchanged
/// confirmed cursor, and adopts the whole saved suffix.
#[test]
fn late_canonical_after_empty_read_waits_for_the_next_applied_message_end() {
    let (mut h, key, generation) = started_for_projection();
    let startup = startup_history(&mut h, &key, generation);
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &startup,
            "get_entries",
            true,
            Some(history(
                serde_json::json!([entry("seed", "seed canonical")]),
                "seed",
            )),
            None,
        )],
    );
    assert_eq!(
        public_snapshot(&mut h, &key)
            .conversation
            .last_entry_id
            .as_deref(),
        Some("seed")
    );
    assert_eq!(
        body_rows(&h, &key),
        vec![("seed canonical".into(), Some("seed".into()))],
        "the completed bootstrap receipt retains one canonical body"
    );
    let reads = h.command_count("get_entries");
    assert_eq!(reads, 1, "bootstrap issued one history read");

    deliver(
        &mut h,
        vec![message_event(
            &key,
            generation,
            "message_end",
            &ended_message("late saved body"),
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "the ended message observes once from the confirmed cursor"
    );
    let command = last_entries_command(&h);
    assert_eq!(command["type"], "get_entries");
    assert_eq!(
        command.get("since").and_then(Value::as_str),
        Some("seed"),
        "the observation anchors on the confirmed cursor"
    );
    let first_read = h.issued("get_entries");
    assert!(
        h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session),
        "the ended-message observation is in flight"
    );

    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &first_read,
            "get_entries",
            true,
            Some(empty_entries()),
            None,
        )],
    );
    assert_eq!(
        public_snapshot(&mut h, &key)
            .conversation
            .last_entry_id
            .as_deref(),
        Some("seed"),
        "an empty receipt leaves the confirmed cursor untouched"
    );
    assert_eq!(
        body_rows(&h, &key),
        vec![
            ("seed canonical".into(), Some("seed".into())),
            ("late saved body".into(), None),
        ],
        "the ended body stays readable without identity"
    );
    assert_eq!(h.command_count("get_entries"), reads + 1);
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session),
        "the empty receipt releases the observation"
    );

    // The saved entry exists offline from here on; no producer event announces it.
    let mut late = entry("late", "late saved body");
    late["parentId"] = "seed".into();

    deliver(
        &mut h,
        vec![
            event(&key, generation, crate::pi::protocol::PiEvent::AgentSettled),
            event(&key, generation, crate::pi::protocol::PiEvent::AgentSettled),
        ],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "settlement is not a saved-entry wake"
    );
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session)
    );
    assert_eq!(
        body_rows(&h, &key),
        vec![
            ("seed canonical".into(), Some("seed".into())),
            ("late saved body".into(), None),
        ],
        "settlement never rewrites the readable ended body"
    );

    deliver(
        &mut h,
        vec![event(
            &key,
            generation,
            crate::pi::protocol::PiEvent::AgentStart,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 1,
        "a start for later work does not re-observe the earlier body"
    );
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session)
    );
    assert_eq!(
        public_snapshot(&mut h, &key)
            .conversation
            .last_entry_id
            .as_deref(),
        Some("seed")
    );

    deliver(
        &mut h,
        vec![message_event(
            &key,
            generation,
            "message_end",
            &ended_message("next ended body"),
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 2,
        "only a new applied MessageEnd wakes history again"
    );
    let second_command = last_entries_command(&h);
    assert_eq!(
        second_command.get("since").and_then(Value::as_str),
        Some("seed"),
        "the second observation starts from the unchanged confirmed cursor"
    );
    let second_read = h.issued("get_entries");
    assert_ne!(
        second_read, first_read,
        "the second observation is a distinct request"
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session)
    );
    assert_eq!(
        body_rows(&h, &key),
        vec![
            ("seed canonical".into(), Some("seed".into())),
            ("late saved body".into(), None),
            ("next ended body".into(), None),
        ],
        "readable bodies stay ordered and uncatalogued bodies stay uncatalogued"
    );

    let mut next = entry("next", "next ended body");
    next["parentId"] = "late".into();
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &second_read,
            "get_entries",
            true,
            Some(history(serde_json::json!([late, next]), "next")),
            None,
        )],
    );
    assert_eq!(
        h.command_count("get_entries"),
        reads + 2,
        "an authoritative receipt needs no further read"
    );
    assert!(
        !h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session)
    );
    let settled = public_snapshot(&mut h, &key);
    assert_eq!(settled.conversation.last_entry_id.as_deref(), Some("next"));
    assert_eq!(settled.conversation.leaf_id.as_deref(), Some("next"));
    assert_eq!(
        body_rows(&h, &key),
        vec![
            ("seed canonical".into(), Some("seed".into())),
            ("late saved body".into(), Some("late".into())),
            ("next ended body".into(), Some("next".into())),
        ],
        "each body has exactly one canonical row"
    );
}

#[test]
fn ended_message_paired_with_appended_entry_confirms_history_before_retained_paging() {
    use octarium_domain::session::history::CanonicalEntryKind;

    let (mut h, key, generation) = started_for_projection();
    h.settle_attached_settings(&key);
    let reads_before = h.command_count("get_entries");

    let body = serde_json::json!({"role":"assistant","content":"paired retained body"});
    let DecodedRecord::Event(appended) = crate::pi::protocol::decode_record(serde_json::json!({
        "type":"entry_appended",
        "entry":{"type":"message","id":"acp-msg-1","message":body}
    })) else {
        panic!("entry appended event")
    };
    deliver(
        &mut h,
        vec![
            message_event(&key, generation, "message_end", &body),
            event(&key, generation, *appended),
        ],
    );

    assert_eq!(
        h.command_count("get_entries"),
        reads_before + 1,
        "a paired provisional append still needs one history confirmation"
    );
    let confirmed = crate::backend::history::durable_pages::snapshot_confirmed_entries(
        h.worker.state.sessions.sessions[&key.session].conversation(),
        1024,
    );
    assert!(
        confirmed.is_empty(),
        "the provisional append is not yet part of the retained page source"
    );

    let read = h.issued("get_entries");
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &read,
            "get_entries",
            true,
            Some(history(
                serde_json::json!([{
                    "type":"message",
                    "id":"acp-msg-1",
                    "message":{"role":"assistant","content":"paired retained body"}
                }]),
                "acp-msg-1",
            )),
            None,
        )],
    );
    let conversation = h.worker.state.sessions.sessions[&key.session].conversation();
    assert_eq!(
        conversation
            .history_entries
            .iter()
            .find(|meta| meta.id.as_deref() == Some("acp-msg-1"))
            .map(|meta| meta.canonical_kind),
        Some(CanonicalEntryKind::Message),
        "the confirmation adopts the exact appended entry"
    );
    assert!(
        crate::backend::history::durable_pages::snapshot_confirmed_entries(conversation, 1024)
            .iter()
            .any(|meta| meta.id.as_deref() == Some("acp-msg-1")),
        "retained paging now includes the confirmed entry"
    );
}
