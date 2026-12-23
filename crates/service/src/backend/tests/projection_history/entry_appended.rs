//! Real request custody and append observations through the composed Backend.
use octarium_api::{SessionKey, snapshots::SessionSnapshot};
use octarium_domain::{
    TimelineItem,
    session::{
        history::{CanonicalEntryKind, SessionEntryKind},
        message::{ContentBlock, MessageRole, NormalizedMessage},
    },
};
use octarium_pi as pi;

use super::*;

fn root_entry() -> Value {
    json!({"type":"message","id":"root","parentId":null,
        "message":{"role":"user","content":"root"}})
}

fn pending_answer(thought: &str) -> Value {
    json!({"type":"message","id":"pending-answer","parentId":"root",
    "message":{"role":"assistant","content":[
        {"type":"thinking","thinking":thought},
        {"type":"text","text":"same visible answer"}
    ]}})
}

fn safe_sibling() -> Value {
    json!({"type":"message","id":"safe-sibling","parentId":"root",
        "message":{"role":"user","content":"safe sibling"}})
}

fn answer_blocks(thought: &str) -> Vec<ContentBlock> {
    vec![
        ContentBlock::Thinking(thought.into()),
        ContentBlock::Text("same visible answer".into()),
    ]
}

fn history_rows<'a>(snapshot: &'a SessionSnapshot, id: &str) -> Vec<&'a NormalizedMessage> {
    snapshot
        .conversation
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::HistoryMessage(message)
                if message.source_entry_id.as_deref() == Some(id) =>
            {
                Some(message)
            }
            _ => None,
        })
        .collect()
}

/// Seed root through the startup read, then retain a genuine second full read.
fn started_with_root_and_accepted_full_read() -> (Harness, SessionKey, u64, String) {
    let (mut h, key, generation) = started_for_projection();
    let initial = startup_history(&mut h, &key, generation);
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &initial,
            "get_entries",
            true,
            Some(history(json!([root_entry()]), "root")),
            None,
        )],
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .as_deref(),
        Some("root")
    );
    let request = h
        .worker
        .send_history_read(
            &key.session,
            pi::agent::commands::intent_from_command(json!({"type":"get_entries"})).unwrap(),
        )
        .unwrap()
        .expect("accepted full history read");
    (h, key, generation, request)
}

#[test]
fn appended_entry_does_not_complete_history_receipt_or_advance_since_and_full_read_resets() {
    let (mut h, key, generation) = started_for_projection();
    let initial = startup_history(&mut h, &key, generation);
    let first = json!({"type":"message","id":"a","message":{"role":"user","content":"original"}});
    let second =
        json!({"type":"message","id":"b","message":{"role":"assistant","content":"answer"}});
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &initial,
            "get_entries",
            true,
            Some(history(json!([first, second]), "b")),
            None,
        )],
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .as_deref(),
        Some("b")
    );
    let full = h
        .worker
        .send_history_read(
            &key.session,
            pi::agent::commands::intent_from_command(json!({"type":"get_entries"})).unwrap(),
        )
        .unwrap()
        .expect("accepted history read");
    let DecodedRecord::Event(appended) = pi::protocol::decode_record(
        json!({"type":"entry_appended","entry":{
        "type":"custom_message","id":"newer","customType":"subagent_control_notice","display":true,"content":"newer observed notification"}}),
    ) else {
        panic!()
    };
    deliver(&mut h, vec![event(&key, generation, *appended)]);
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .last_entry_id
            .as_deref(),
        Some("b")
    );
    // The correlated full response precedes the newer observed entry. It removes
    // old b while keeping the unconfirmed notification, and owns the new cursor.
    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &full,
            "get_entries",
            true,
            Some(history(json!([first]), "a")),
            None,
        )],
    );
    let state = h.worker.state.sessions.sessions[&key.session].conversation();
    assert_eq!(state.last_entry_id.as_deref(), Some("a"));
    assert_eq!(state.leaf_id.as_deref(), Some("a"));
    let text = state
        .timeline
        .iter()
        .filter_map(|i| match i {
            TimelineItem::Message(m) | TimelineItem::HistoryMessage(m) => Some(m.plain_text()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(text, ["original", "newer observed notification"]);
}

#[test]
fn conflicting_typed_history_receipt_retains_exact_pending_append() {
    let (mut h, key, generation, request) = started_with_root_and_accepted_full_read();
    let original = pending_answer("new thought");
    let DecodedRecord::Event(appended) =
        pi::protocol::decode_record(json!({"type":"entry_appended","entry":original}))
    else {
        panic!("entry appended event")
    };
    deliver(&mut h, vec![event(&key, generation, *appended)]);

    let before = public_snapshot(&mut h, &key);
    let pending_entries = &before.conversation.pending_appended_entries;
    let [pending] = pending_entries.as_slice() else {
        panic!("expected one pending append, got {pending_entries:?}");
    };
    assert_eq!(pending.meta.id.as_deref(), Some("pending-answer"));
    assert_eq!(pending.meta.parent_id.as_deref(), Some("root"));
    let SessionEntryKind::Message(message) = &pending.kind else {
        panic!("expected a pending message");
    };
    assert_eq!(message.source_entry_id.as_deref(), Some("pending-answer"));
    assert_eq!(message.role, MessageRole::Assistant);
    assert_eq!(message.blocks, answer_blocks("new thought"));
    assert_eq!(
        before
            .conversation
            .history_entries
            .iter()
            .filter(|meta| meta.id.as_deref() == Some("pending-answer"))
            .map(|meta| meta.canonical_kind)
            .collect::<Vec<_>>(),
        [CanonicalEntryKind::Unknown]
    );
    assert_eq!(before.conversation.last_entry_id.as_deref(), Some("root"));
    assert_eq!(before.conversation.leaf_id.as_deref(), Some("root"));
    let rows = history_rows(&before, "pending-answer");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].role, MessageRole::Assistant);
    assert_eq!(rows[0].blocks, answer_blocks("new thought"));
    let observed = pending.clone();

    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            true,
            Some(history(
                json!([root_entry(), pending_answer("old thought"), safe_sibling()]),
                "safe-sibling",
            )),
            None,
        )],
    );
    assert!(
        !h.worker
            .state
            .history
            .accepted_history_reads
            .get(&key.session)
            .is_some_and(|reads| reads.contains_key(&request)),
        "the conflicting reply must be consumed"
    );
    let after = public_snapshot(&mut h, &key);
    let siblings = history_rows(&after, "safe-sibling");
    assert_eq!(siblings.len(), 1);
    assert_eq!(siblings[0].role, MessageRole::User);
    assert_eq!(siblings[0].plain_text(), "safe sibling");
    assert_eq!(
        after.conversation.last_entry_id.as_deref(),
        Some("safe-sibling")
    );
    assert_eq!(after.conversation.leaf_id.as_deref(), Some("safe-sibling"));

    let retained = after
        .conversation
        .pending_appended_entries
        .iter()
        .filter(|entry| entry.meta.id.as_deref() == Some("pending-answer"))
        .collect::<Vec<_>>();
    assert_eq!(
        retained,
        vec![&observed],
        "a conflicting typed history receipt must retain the exact pending append"
    );
    assert_eq!(
        after
            .conversation
            .history_entries
            .iter()
            .filter(|meta| meta.id.as_deref() == Some("pending-answer"))
            .map(|meta| meta.canonical_kind)
            .collect::<Vec<_>>(),
        [CanonicalEntryKind::Unknown],
        "the pending metadata stays provisional and no conflicting canonical class is installed"
    );
    let rows = history_rows(&after, "pending-answer");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].role, MessageRole::Assistant);
    assert_eq!(rows[0].source_entry_id.as_deref(), Some("pending-answer"));
    assert_eq!(
        rows[0].blocks,
        answer_blocks("new thought"),
        "the stale body must not replace the pending body"
    );
}

#[test]
fn canonical_typed_history_receipt_classifies_the_pending_entry() {
    let (mut h, key, generation, request) = started_with_root_and_accepted_full_read();
    let original = pending_answer("new thought");
    let DecodedRecord::Event(appended) =
        pi::protocol::decode_record(json!({"type":"entry_appended","entry":original.clone()}))
    else {
        panic!("entry appended event")
    };
    deliver(&mut h, vec![event(&key, generation, *appended)]);
    assert_eq!(
        public_snapshot(&mut h, &key)
            .conversation
            .pending_appended_entries
            .len(),
        1
    );

    deliver(
        &mut h,
        vec![response(
            &key,
            generation,
            &request,
            "get_entries",
            true,
            Some(history(
                json!([root_entry(), original.clone(), safe_sibling()]),
                "safe-sibling",
            )),
            None,
        )],
    );
    assert!(
        !h.worker
            .state
            .history
            .accepted_history_reads
            .get(&key.session)
            .is_some_and(|reads| reads.contains_key(&request)),
        "the canonical reply must be consumed"
    );
    let after = public_snapshot(&mut h, &key);
    assert_eq!(
        after
            .conversation
            .history_entries
            .iter()
            .filter(|meta| meta.id.as_deref() == Some("pending-answer"))
            .map(|meta| meta.canonical_kind)
            .collect::<Vec<_>>(),
        [CanonicalEntryKind::Message]
    );
    assert!(after.conversation.pending_appended_entries.is_empty());
    let rows = history_rows(&after, "pending-answer");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].role, MessageRole::Assistant);
    assert_eq!(rows[0].source_entry_id.as_deref(), Some("pending-answer"));
    assert_eq!(rows[0].blocks, answer_blocks("new thought"));
}
