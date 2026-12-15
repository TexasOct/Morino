use serde_json::json;

use crate::session::{
    conversation::HistoryApplyMode,
    history::{CanonicalEntryKind, EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage},
    projection::{ConversationSnapshot, ConversationState},
};

fn message_entry(id: &str, parent: Option<&str>) -> SessionEntry {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(id.into())],
        json!({"source": id}),
    );
    message.source_entry_id = Some(id.into());
    SessionEntry {
        meta: EntryMeta::new(
            Some(id.into()),
            parent.map(str::to_owned),
            None,
            json!({"entry": id}),
        ),
        kind: SessionEntryKind::Message(message),
    }
}

fn other_entry(id: &str, parent: Option<&str>, kind: SessionEntryKind) -> SessionEntry {
    SessionEntry {
        meta: EntryMeta::new(
            Some(id.into()),
            parent.map(str::to_owned),
            None,
            json!({"entry": id}),
        ),
        kind,
    }
}

fn apply(state: &mut ConversationState, entries: Vec<SessionEntry>, leaf: Option<&str>) {
    state.apply_history_batch(
        HistoryBatch {
            entries,
            leaf_id: leaf.map(str::to_owned),
            usage: None,
            hooks: Vec::new(),
            hook_retention: None,
        },
        HistoryApplyMode::Incremental,
    );
}

fn branch(state: &ConversationState) -> Option<Vec<String>> {
    ConversationSnapshot::from(state).canonical_branch_messages()
}

#[test]
fn complete_branch_is_root_to_leaf_messages_only() {
    let mut state = ConversationState::default();
    apply(
        &mut state,
        vec![
            message_entry("root", None),
            message_entry("side", Some("root")),
            other_entry("metadata", Some("root"), SessionEntryKind::ContextMetadata),
            other_entry("tokens", Some("metadata"), SessionEntryKind::Usage),
            message_entry("leaf", Some("tokens")),
        ],
        Some("leaf"),
    );

    assert_eq!(
        branch(&state),
        Some(vec!["root".into(), "leaf".into()]),
        "the side branch and proven non-message entries do not join the chain"
    );
    let snapshot = ConversationSnapshot::from(&state);
    assert!(
        snapshot
            .history_entries
            .iter()
            .all(|entry| entry.canonical_kind != CanonicalEntryKind::Unknown),
        "confirmed typed entries carry their canonical classification"
    );
}

#[test]
fn complete_branch_may_end_at_a_non_message_entry() {
    let mut state = ConversationState::default();
    apply(
        &mut state,
        vec![
            message_entry("root", None),
            other_entry("header", Some("root"), SessionEntryKind::SessionHeader),
        ],
        Some("header"),
    );

    assert_eq!(branch(&state), Some(vec!["root".into()]));
}

#[test]
fn truncated_or_unknown_leaf_is_not_a_complete_branch() {
    let mut truncated = ConversationState::default();
    apply(
        &mut truncated,
        vec![message_entry("leaf", Some("omitted-parent"))],
        Some("leaf"),
    );
    assert_eq!(branch(&truncated), None);

    let mut unknown_leaf = ConversationState::default();
    apply(
        &mut unknown_leaf,
        vec![message_entry("root", None)],
        Some("missing"),
    );
    assert_eq!(branch(&unknown_leaf), None);
}

#[test]
fn missing_leaf_does_not_prove_empty_history() {
    let state = ConversationState::default();
    assert_eq!(branch(&state), None);
}

#[test]
fn unknown_classification_on_the_branch_withholds_proof() {
    let mut state = ConversationState::default();
    apply(
        &mut state,
        vec![
            message_entry("root", None),
            other_entry(
                "opaque",
                Some("root"),
                SessionEntryKind::Unknown {
                    entry_type: Some("future-entry".into()),
                },
            ),
            message_entry("leaf", Some("opaque")),
        ],
        Some("leaf"),
    );

    assert_eq!(branch(&state), None);
}

#[test]
fn duplicate_cycle_and_missing_parent_are_rejected() {
    let mut duplicate = ConversationState::default();
    apply(
        &mut duplicate,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
        ],
        Some("leaf"),
    );
    let mut snapshot = ConversationSnapshot::from(&duplicate);
    snapshot
        .history_entries
        .push(snapshot.history_entries[0].clone());
    assert_eq!(snapshot.canonical_branch_messages(), None);

    let mut cycle = ConversationState::default();
    apply(
        &mut cycle,
        vec![
            message_entry("root", Some("leaf")),
            message_entry("leaf", Some("root")),
        ],
        Some("leaf"),
    );
    assert_eq!(branch(&cycle), None);

    let mut missing_parent = ConversationState::default();
    apply(
        &mut missing_parent,
        vec![message_entry("root", Some("absent"))],
        Some("root"),
    );
    assert_eq!(branch(&missing_parent), None);
}

#[test]
fn pending_same_id_update_withholds_proof_but_new_pending_append_does_not() {
    let mut state = ConversationState::default();
    apply(
        &mut state,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
        ],
        Some("leaf"),
    );

    state.apply_appended_entry(message_entry("pending", Some("leaf")));
    assert_eq!(
        branch(&state),
        Some(vec!["root".into(), "leaf".into()]),
        "an unconfirmed extension beyond the confirmed leaf is not confirmation"
    );

    let mut updated = message_entry("leaf", Some("root"));
    updated.meta.timestamp = Some("later".into());
    assert!(state.apply_history_entry_update(updated));
    assert_eq!(state.pending_history_updates.len(), 1);
    assert_eq!(
        branch(&state),
        None,
        "a same-ID unconfirmed update makes the confirmed branch ambiguous"
    );
}

#[test]
fn appended_entries_remain_unknown_until_confirmed() {
    let mut state = ConversationState::default();
    state.apply_appended_entry(message_entry("pending", None));
    assert_eq!(
        ConversationSnapshot::from(&state).history_entries[0].canonical_kind,
        CanonicalEntryKind::Unknown
    );
    assert_eq!(branch(&state), None);
}

#[test]
fn duplicate_id_within_one_history_batch_withholds_proof_without_duplicate_row() {
    let mut state = ConversationState::default();
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![
                message_entry("root", None),
                message_entry("leaf", Some("root")),
                message_entry("leaf", Some("root")),
            ],
            leaf_id: Some("leaf".into()),
            usage: None,
            hooks: Vec::new(),
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );

    let snapshot = ConversationSnapshot::from(&state);
    assert_eq!(
        snapshot.canonical_branch_messages(),
        None,
        "a duplicate in one response is ambiguous even when identical"
    );
    assert_eq!(
        snapshot.history_entries.len(),
        3,
        "one extra metadata row records the ambiguity"
    );
    assert_eq!(
        snapshot.timeline.len(),
        2,
        "the duplicate never renders a second row"
    );
}

#[test]
fn conflicting_incremental_replay_is_ambiguous_and_does_not_grow_duplicates() {
    let mut state = ConversationState::default();
    apply(
        &mut state,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
        ],
        Some("leaf"),
    );
    let mut conflicting = message_entry("leaf", Some("root"));
    conflicting.meta.raw = json!({"entry": "changed"}).into();
    apply(&mut state, vec![conflicting.clone()], Some("leaf"));

    assert_eq!(branch(&state), None);
    assert_eq!(state.history_entries.len(), 3);
    assert_eq!(state.timeline.len(), 2);

    apply(&mut state, vec![conflicting], Some("leaf"));
    assert_eq!(branch(&state), None);
    assert_eq!(
        state.history_entries.len(),
        3,
        "repeated conflict retains one ambiguity row, not an unbounded chain"
    );
}

#[test]
fn exact_incremental_confirmation_remains_proven_and_idempotent() {
    let mut state = ConversationState::default();
    let root = message_entry("root", None);
    let leaf = message_entry("leaf", Some("root"));
    apply(&mut state, vec![root, leaf.clone()], Some("leaf"));

    apply(&mut state, vec![leaf], Some("leaf"));
    assert_eq!(branch(&state), Some(vec!["root".into(), "leaf".into()]));
    assert_eq!(state.history_entries.len(), 2);
    assert_eq!(state.timeline.len(), 2);
}

#[test]
fn full_corrected_replay_clears_retained_ambiguity() {
    let mut state = ConversationState::default();
    apply(
        &mut state,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
        ],
        Some("leaf"),
    );
    let mut conflicting = message_entry("leaf", Some("root"));
    conflicting.meta.raw = json!({"entry": "changed"}).into();
    apply(&mut state, vec![conflicting], Some("leaf"));
    assert_eq!(branch(&state), None);

    state.apply_history_batch(
        HistoryBatch {
            entries: vec![
                message_entry("root", None),
                message_entry("leaf", Some("root")),
            ],
            leaf_id: Some("leaf".into()),
            usage: None,
            hooks: Vec::new(),
            hook_retention: None,
        },
        HistoryApplyMode::Full,
    );
    assert_eq!(branch(&state), Some(vec!["root".into(), "leaf".into()]));
    assert_eq!(state.history_entries.len(), 2);
}

#[test]
fn provisional_confirmation_classifies_and_releases_pending_holdback() {
    let mut state = ConversationState::default();
    let pending = message_entry("pending", Some("root"));
    state.apply_appended_entry(pending.clone());
    assert_eq!(
        branch(&state),
        None,
        "a provisional observation alone does not prove a branch"
    );
    assert_eq!(
        ConversationSnapshot::from(&state)
            .history_entries
            .iter()
            .find(|meta| meta.id.as_deref() == Some("pending"))
            .unwrap()
            .canonical_kind,
        CanonicalEntryKind::Unknown
    );

    apply(
        &mut state,
        vec![message_entry("root", None), pending],
        Some("pending"),
    );
    assert_eq!(branch(&state), Some(vec!["root".into(), "pending".into()]));
    assert!(
        state.pending_appended_entries.is_empty(),
        "confirmed rows retire the provisional holdback"
    );
    assert_eq!(
        ConversationSnapshot::from(&state)
            .history_entries
            .iter()
            .find(|meta| meta.id.as_deref() == Some("pending"))
            .unwrap()
            .canonical_kind,
        CanonicalEntryKind::Message
    );
}

#[test]
fn off_branch_provisional_observation_does_not_change_confirmed_branch() {
    let mut state = ConversationState::default();
    apply(
        &mut state,
        vec![
            message_entry("root", None),
            message_entry("leaf", Some("root")),
        ],
        Some("leaf"),
    );
    state.apply_appended_entry(message_entry("side", Some("root")));

    assert_eq!(
        branch(&state),
        Some(vec!["root".into(), "leaf".into()]),
        "only the confirmed current branch contributes proof"
    );
    assert_eq!(state.pending_appended_entries.len(), 1);
}

#[test]
fn ambiguous_same_id_receipt_retains_pending_observation_in_either_order() {
    for mode in [HistoryApplyMode::Full, HistoryApplyMode::Incremental] {
        for conflicting_first in [false, true] {
            let mut state = ConversationState::default();
            apply(&mut state, vec![message_entry("root", None)], Some("root"));
            let pending = message_entry("answer", Some("root"));
            state.apply_appended_entry(pending.clone());

            let mut conflicting = message_entry("answer", Some("root"));
            let SessionEntryKind::Message(message) = &mut conflicting.kind else {
                unreachable!("message_entry builds a message")
            };
            message.blocks = vec![ContentBlock::Thinking("stale".into())];
            assert_eq!(
                conflicting.meta.raw, pending.meta.raw,
                "the ambiguity is in the typed payload, not the outer envelope"
            );

            let entries = if conflicting_first {
                vec![message_entry("root", None), conflicting, pending.clone()]
            } else {
                vec![message_entry("root", None), pending.clone(), conflicting]
            };
            state.apply_history_batch(
                HistoryBatch {
                    entries,
                    leaf_id: Some("answer".into()),
                    usage: None,
                    hooks: Vec::new(),
                    hook_retention: None,
                },
                mode,
            );

            let snapshot = ConversationSnapshot::from(&state);
            assert_eq!(
                snapshot.pending_appended_entries,
                vec![pending.clone()],
                "{mode:?} must retain the exact original observation"
            );
            let rows = snapshot
                .history_entries
                .iter()
                .filter(|meta| meta.id.as_deref() == Some("answer"))
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), 1, "{mode:?} keeps one metadata row");
            assert_eq!(rows[0].canonical_kind, CanonicalEntryKind::Unknown);
            assert_eq!(
                snapshot.canonical_branch_messages(),
                None,
                "{mode:?} cannot prove a branch through an ambiguous pending ID"
            );

            let entries = vec![message_entry("root", None), pending.clone()];
            state.apply_history_batch(
                HistoryBatch {
                    entries,
                    leaf_id: Some("answer".into()),
                    usage: None,
                    hooks: Vec::new(),
                    hook_retention: None,
                },
                mode,
            );
            let snapshot = ConversationSnapshot::from(&state);
            assert!(snapshot.pending_appended_entries.is_empty());
            let rows = snapshot
                .history_entries
                .iter()
                .filter(|meta| meta.id.as_deref() == Some("answer"))
                .collect::<Vec<_>>();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].canonical_kind, CanonicalEntryKind::Message);
            assert_eq!(
                snapshot.canonical_branch_messages(),
                Some(vec!["root".into(), "answer".into()])
            );
        }
    }
}

#[test]
fn typed_confirmation_retires_unclassified_pending_update() {
    let mut state = ConversationState::default();
    let mut update = message_entry("leaf", Some("root"));
    update.meta.timestamp = Some("later".into());
    assert!(state.apply_history_entry_update(update.clone()));
    assert_eq!(state.pending_history_updates.len(), 1);

    let mut confirmed = update.clone();
    confirmed.meta.canonical_kind = CanonicalEntryKind::Message;
    state.apply_history_batch(
        HistoryBatch {
            entries: vec![message_entry("root", None), confirmed],
            leaf_id: Some("leaf".into()),
            usage: None,
            hooks: Vec::new(),
            hook_retention: None,
        },
        HistoryApplyMode::Incremental,
    );

    assert!(
        state.pending_history_updates.is_empty(),
        "the typed read confirms the same unclassified observation"
    );
    assert_eq!(branch(&state), Some(vec!["root".into(), "leaf".into()]));
}
