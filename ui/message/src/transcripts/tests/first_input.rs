//! Offline control for the first User row across one recorded Pi lifecycle.
//! This proves domain and projector row persistence only: it is not native
//! viewport evidence and does not establish service/resource revisions.
use octarium_domain::{
    TimelineItem,
    session::{
        conversation::HistoryApplyMode,
        message::{ContentBlock, MessageRole, NormalizedMessage},
    },
};
use octarium_pi::{
    history::entry::decode_history_batch,
    protocol::{DecodedRecord, decode_record},
};
use serde_json::{Value, json};

use super::*;

fn recording() -> Value {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/pi_window_lifecycle.json"
    )))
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

fn one_user(state: &ConversationState) -> Option<&NormalizedMessage> {
    let users = messages(state)
        .into_iter()
        .filter(|message| message.role == MessageRole::User)
        .collect::<Vec<_>>();
    match users.as_slice() {
        [] => None,
        [user] => Some(user),
        _ => panic!("one recorded prompt must project one User message"),
    }
}

fn prompt(state: &ConversationState) -> Option<String> {
    one_user(state).map(|user| {
        let texts = user
            .blocks
            .iter()
            .filter_map(|block| match block {
                ContentBlock::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [text] = texts.as_slice() else {
            panic!("recorded User message must contain one text body")
        };
        (*text).to_owned()
    })
}

/// Recursively match the exact User presentation row containing the prompt.
fn user_rows(rows: &[TranscriptRow], prompt: &str, found: &mut Vec<rows::RowId>) {
    for row in rows {
        if row.presentation == rows::RowPresentation::User
            && row
                .sections
                .iter()
                .any(|section| section.text.as_ref() == prompt)
        {
            found.push(row.id);
        }
        user_rows(&row.children, prompt, found);
    }
}

fn projected_users(
    owner: &mut Transcripts,
    service: &ServiceId,
    snapshot: &SessionSnapshot,
    prompt: &str,
) -> Vec<rows::RowId> {
    let projected = owner.project(service, snapshot);
    let mut rows = Vec::new();
    user_rows(&projected, prompt, &mut rows);
    rows
}

#[test]
fn recorded_first_user_row_and_delayed_history_keep_one_prompt() {
    let (service, mut snapshot) = fixture(0);
    assert!(snapshot.summary.session_file.is_none());
    let recorded = recording();
    let events = recorded["events"].as_array().expect("events");
    assert_eq!(events.len(), 30);
    assert!(events.iter().all(|event| event["type"] != "entry_appended"));

    let mut state = ConversationState::default();
    let mut owner = Transcripts::default();
    // The empty reading allocates the namespace its first row will carry.
    assert!(owner.project(&service, &snapshot).is_empty());
    let namespace = owner.projectors[&snapshot.key].namespace;

    let mut seen_prompt: Option<String> = None;
    let mut first_raw: Option<Value> = None;
    let mut first_blocks: Option<Vec<ContentBlock>> = None;
    let mut first_row: Option<rows::RowId> = None;
    let mut row_ids = Vec::new();
    for (index, raw) in events.iter().enumerate() {
        apply(&mut state, raw.clone());
        snapshot.conversation = ConversationSnapshot::from(&state);
        // Projection control, not a service/resource revision proof.
        snapshot.transcript.sources += 1;
        snapshot.transcript.stream += 1;
        snapshot.revision += 1;
        let projected = owner.project(&service, &snapshot);
        let Some(prompt) = prompt(&state) else {
            continue;
        };
        if let Some(first) = &seen_prompt {
            assert_eq!(first, &prompt, "event {index}: prompt body changed");
        } else {
            let user = one_user(&state).expect("recorded user");
            seen_prompt = Some(prompt.clone());
            first_raw = Some(user.raw.value().into_owned());
            first_blocks = Some(user.blocks.clone());
        }
        let mut rows = Vec::new();
        user_rows(&projected, &prompt, &mut rows);
        assert_eq!(
            rows.len(),
            1,
            "event {index}: exact User row must survive later assistant events"
        );
        let id = rows[0];
        assert_eq!(
            id.namespace(),
            namespace,
            "event {index}: namespace rotated"
        );
        if first_row.is_none() {
            first_row = Some(id);
        }
        assert_eq!(
            Some(id),
            first_row,
            "event {index}: first User RowId changed"
        );
        if row_ids.last() != Some(&id) {
            row_ids.push(id);
        }
    }
    let prompt = seen_prompt.expect("recording contains a User prompt");
    assert_eq!(messages(&state).len(), 4, "user, call, result, answer");
    let ended_raw = messages(&state)
        .iter()
        .map(|message| message.raw.clone())
        .collect::<Vec<_>>();
    let ended_blocks = messages(&state)
        .iter()
        .map(|message| message.blocks.clone())
        .collect::<Vec<_>>();
    assert_eq!(first_raw.as_ref(), Some(ended_raw[0].value().as_ref()));
    assert_eq!(first_blocks.as_ref(), Some(&ended_blocks[0]));
    assert!(
        messages(&state)
            .iter()
            .all(|message| message.source_entry_id.is_none())
    );

    // An empty Full read must not discard the uncommitted observation.
    state.apply_history_batch(
        decode_history_batch(json!({"entries": []})),
        HistoryApplyMode::Full,
    );
    assert_eq!(messages(&state).len(), 4);
    assert_eq!(
        messages(&state)
            .iter()
            .filter(|m| m.role == MessageRole::User)
            .count(),
        1
    );
    assert!(
        messages(&state)
            .iter()
            .all(|message| message.source_entry_id.is_none())
    );
    snapshot.conversation = ConversationSnapshot::from(&state);
    snapshot.transcript.sources += 1;
    snapshot.transcript.stream += 1;
    snapshot.revision += 1;
    let after_empty = projected_users(&mut owner, &service, &snapshot, &prompt);
    assert_eq!(
        after_empty,
        vec![first_row.expect("recorded first User RowId")],
        "empty Full read retains the User row"
    );

    // Only the delayed canonical read supplies native entry IDs.
    let canonical = decode_history_batch(recorded.clone());
    assert_eq!(canonical.entries.len(), 7);
    state.apply_history_batch(canonical.clone(), HistoryApplyMode::Incremental);
    let once = state.timeline.clone();
    let users = messages(&state)
        .into_iter()
        .filter(|message| message.role == MessageRole::User)
        .collect::<Vec<_>>();
    assert_eq!(users.len(), 1);
    assert_eq!(users[0].raw, ended_raw[0]);
    assert_eq!(users[0].blocks, ended_blocks[0]);
    assert!(users[0].source_entry_id.is_some());
    assert!(
        messages(&state)
            .iter()
            .all(|message| message.source_entry_id.is_some())
    );
    let canonical_ids = canonical
        .entries
        .iter()
        .map(|entry| entry.meta.id.clone().expect("canonical entry id"))
        .collect::<Vec<_>>();
    assert_eq!(state.history_entries.len(), canonical_ids.len());
    for id in &canonical_ids {
        assert!(
            state
                .history_entries
                .iter()
                .any(|meta| meta.id.as_ref() == Some(id)),
            "canonical ID {id} must remain in state"
        );
    }
    assert_eq!(state.last_entry_id.as_deref(), recorded["leafId"].as_str());
    assert_eq!(state.leaf_id.as_deref(), recorded["leafId"].as_str());

    snapshot.conversation = ConversationSnapshot::from(&state);
    snapshot.transcript.sources += 1;
    snapshot.transcript.stream += 1;
    snapshot.revision += 1;
    let after_history = projected_users(&mut owner, &service, &snapshot, &prompt);
    assert_eq!(
        after_history,
        vec![first_row.expect("recorded first User RowId")],
        "canonical history keeps one User row"
    );

    state.apply_history_batch(canonical, HistoryApplyMode::Incremental);
    assert_eq!(state.timeline, once, "repeated history must not duplicate");
    snapshot.conversation = ConversationSnapshot::from(&state);
    snapshot.transcript.sources += 1;
    snapshot.transcript.stream += 1;
    snapshot.revision += 1;
    let repeated = projected_users(&mut owner, &service, &snapshot, &prompt);
    assert_eq!(
        repeated,
        vec![first_row.expect("recorded first User RowId")],
        "repeated canonical read keeps one User row"
    );
    assert_eq!(row_ids.len(), 1, "distinct first User RowIds: {row_ids:?}");

    eprintln!(
        "first_input: namespace={namespace} first_row={:?} distinct_row_ids={row_ids:?}",
        first_row.expect("recorded first User RowId"),
    );
}
