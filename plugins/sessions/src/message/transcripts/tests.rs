//! Parent consumer: reference equivalence plus retained identity/record boundaries.
use morino_api::{
    BackendId,
    snapshots::{OpeningSnapshot, SettingsSnapshot},
};
use morino_domain::{
    ActivityItem, ActivityKind, ActivityState, ConversationSnapshot, ConversationState,
    RuntimeState, SessionId, SessionSummary, TimelineItem,
    session::{
        activity::{ActivityTiming, ObservedToolTiming},
        history::EntryMeta,
        message::{ContentBlock, MessageRole, NormalizedMessage},
        provenance::TranscriptSnapshot,
    },
    workspace::WorkspaceId,
};
use serde_json::json;

use super::*;

mod first_input;
mod viewport;

pub(super) fn fixture(count: usize) -> (ServiceId, SessionSnapshot) {
    let backend = BackendId::parse("reading-sharing").unwrap();
    let service = ServiceId {
        backend: backend.clone(),
        epoch: 1,
    };
    let id = SessionId("sharing-session".into());
    let key = SessionKey {
        workspace: WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse("sharing-workspace").unwrap(),
        },
        session: id.clone(),
    };
    let mut state = ConversationState::default();
    for index in 0..count {
        let mut message = NormalizedMessage::new(
            if index % 2 == 0 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            vec![ContentBlock::Text(format!("unchanged message {index}"))],
            json!({}),
        );
        message.source_entry_id = Some(format!("entry-{index}"));
        // Exact producer identity authorizes the presenter's cumulative update
        // handoff. Equal canonical IDs/text alone do not preserve native keys.
        message.producer_message_id = Some(format!("producer-{index}"));
        state.timeline.push(TimelineItem::HistoryMessage(message));
        state.timeline_sequences.push(Some(index as u64 + 1));
    }
    (
        service,
        SessionSnapshot {
            reading_window: None,
            read_state: Default::default(),
            key,
            summary: SessionSummary {
                id,
                session_file: None,
                workspace_root: Default::default(),
                name: Some("fixture".into()),
                name_display: None,
                first_message: None,
                last_activity: 0,
                runtime_state: RuntimeState::Dormant,
                unread_activity: false,
            },
            opening: Some(OpeningSnapshot {
                incarnation: 1,
                history_loading: false,
                history_error: None,
                source_revision: 1,
            }),
            generation: None,
            input_capabilities: None,
            permissions: vec![],
            permission_timeout: None,
            commands: None,
            transition_prepared: false,
            extension_request_version: None,
            editor_text: None,
            revision: 1,
            transcript: TranscriptSnapshot {
                sources: 1,
                ..Default::default()
            },
            conversation: ConversationSnapshot::from(&state),
            settings: SettingsSnapshot::default(),
            runtime: RuntimeState::Dormant,
            queue: vec![],
            queue_state: None,
        },
    )
}

fn reference(owner: &Transcripts, snapshot: &SessionSnapshot) -> Vec<TranscriptRow> {
    let retained = &owner.projectors[&snapshot.key];
    let mut presentation = Presentation::default();
    presentation.update_read(TranscriptRead::from_snapshot(snapshot), |_, _| true);
    let mut groups = ActivityGroups::default();
    groups.rebuild(&presentation.rows, |_| false);
    rows::project(
        retained.namespace,
        &groups,
        &retained.locale,
        snapshot.conversation.work_started_at,
    )
}

#[test]
fn locale_switch_keeps_one_formatter_owner_for_all_retained_projectors() {
    let (service, template) = fixture(1);
    let mut owner = Transcripts::default();
    let snapshots: Vec<_> = (0..32)
        .map(|index| {
            let mut snapshot = template.clone();
            snapshot.key.session = SessionId(format!("locale-{index}"));
            snapshot.summary.id = snapshot.key.session.clone();
            snapshot
        })
        .collect();
    let before: Vec<_> = snapshots
        .iter()
        .map(|s| owner.project(&service, s))
        .collect();
    assert!(owner.set_locale(SupportedLocale::ZhCn));
    assert!(owner.projectors.values().all(|p| p.dirty));
    for (snapshot, before) in snapshots.iter().zip(&before) {
        let after = owner.project(&service, snapshot);
        assert_eq!(after[0].id, before[0].id);
        assert_eq!(after.as_ref(), &reference(&owner, snapshot));
        assert!(!Arc::ptr_eq(&after, before));
        assert!(Arc::ptr_eq(&after, &owner.project(&service, snapshot)));
    }
    assert!(!owner.set_locale(SupportedLocale::ZhCn));
    // Mutating the shared formatter is visible to every retained projector.
    // This probe intentionally bypasses invalidation; don't project after it.
    owner.locale.set_locale(SupportedLocale::EnUs);
    assert!(
        owner
            .projectors
            .values()
            .all(|p| p.locale.locale() == SupportedLocale::EnUs)
    );
}

#[test]
fn locale_switch_and_new_projector_translate_tool_state_without_rotating_rows() {
    let (service, mut snapshot) = fixture(1);
    snapshot
        .conversation
        .timeline
        .push(TimelineItem::Message(NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::ToolCall {
                id: "localized-tool".into(),
                name: "read".into(),
                arguments: json!({}).into(),
                argument_buffer: String::new(),
            }],
            json!({}),
        )));
    snapshot.conversation.activities.insert(
        "localized-tool".into(),
        ActivityItem::new(
            "localized-tool".into(),
            "read".into(),
            ActivityKind::Tool,
            ActivityState::Running,
            None,
        ),
    );
    let state_text = |rows: &[TranscriptRow]| {
        rows.iter()
            .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
            .find(|row| !row.group && row.activity_state == Some(ActivityState::Running))
            .expect("running tool fixture")
            .status
            .clone()
    };
    let mut owner = Transcripts::default();
    let english = owner.project(&service, &snapshot);
    assert_eq!(state_text(&english), "running");
    assert!(owner.set_locale(SupportedLocale::ZhCn));
    let chinese = owner.project(&service, &snapshot);
    assert_eq!(state_text(&chinese), "运行中");
    assert_eq!(
        english.iter().map(|row| row.id).collect::<Vec<_>>(),
        chinese.iter().map(|row| row.id).collect::<Vec<_>>()
    );
    let mut fresh = snapshot.clone();
    fresh.key.session = SessionId("born-in-chinese".into());
    fresh.summary.id = fresh.key.session.clone();
    assert_eq!(state_text(&owner.project(&service, &fresh)), "运行中");
    assert!(owner.set_locale(SupportedLocale::EnUs));
    assert_eq!(state_text(&owner.project(&service, &snapshot)), "running");
    assert_eq!(state_text(&owner.project(&service, &fresh)), "running");
}

#[test]
fn fixed_1000_row_parent_tail_update_shares_999_records_and_matches_fresh_reference() {
    let (service, mut snapshot) = fixture(1000);
    let mut owner = Transcripts::default();
    let before = owner.project(&service, &snapshot);
    assert_eq!(before.as_ref(), &reference(&owner, &snapshot));
    assert!(Arc::ptr_eq(&before, &owner.project(&service, &snapshot)));
    let TimelineItem::HistoryMessage(message) = snapshot.conversation.timeline.last_mut().unwrap()
    else {
        unreachable!()
    };
    message.blocks = vec![ContentBlock::Text("changed tail".into())];
    snapshot.transcript.sources += 1;
    let after = owner.project(&service, &snapshot);
    assert_eq!(after.as_ref(), &reference(&owner, &snapshot));
    let shared = before
        .iter()
        .zip(after.iter())
        .filter(|(old, new)| old.same_record(new))
        .count();
    assert_eq!(shared, 999);
    assert!(!before[999].same_record(&after[999]));
    assert_eq!(
        before.iter().map(|row| row.id).collect::<Vec<_>>(),
        after.iter().map(|row| row.id).collect::<Vec<_>>()
    );
    assert!(Arc::ptr_eq(&after, &owner.project(&service, &snapshot)));
}

#[test]
fn parent_metadata_locale_and_source_replacement_never_use_text_only_invalidation() {
    let (mut service, mut snapshot) = fixture(3);
    let mut owner = Transcripts::default();
    let before = owner.project(&service, &snapshot);
    let mut meta = EntryMeta::new(Some("entry-0".into()), None, None, json!({}));
    meta.timestamp = Some("2026-11-14T12:00:00Z".into());
    snapshot.conversation.history_entries.push(meta);
    // Neither transcript counter nor message text changes.
    let timed = owner.project(&service, &snapshot);
    assert_eq!(timed.as_ref(), &reference(&owner, &snapshot));
    assert!(!timed[0].same_record(&before[0]));
    assert!(timed[0].sent_at.is_some());
    assert!(timed[1].same_record(&before[1]));
    owner.set_locale(SupportedLocale::ZhCn);
    let translated = owner.project(&service, &snapshot);
    assert_eq!(translated.as_ref(), &reference(&owner, &snapshot));
    assert_eq!(translated[0].id, timed[0].id);
    assert!(!Arc::ptr_eq(&translated, &timed));
    service.epoch += 1;
    let epoch = owner.project(&service, &snapshot);
    assert_ne!(epoch[0].id, translated[0].id);
    assert_eq!(epoch.as_ref(), &reference(&owner, &snapshot));
    snapshot.opening.as_mut().unwrap().incarnation += 1;
    let reopened = owner.project(&service, &snapshot);
    assert_ne!(reopened[0].id, epoch[0].id);
    owner.remove(&snapshot.key);
    let recreated = owner.project(&service, &snapshot);
    assert_ne!(recreated[0].id, reopened[0].id);
    assert_eq!(recreated.as_ref(), &reference(&owner, &snapshot));
}

#[test]
fn parent_same_revision_tool_timing_output_and_outcome_match_full_reference() {
    let (service, mut snapshot) = fixture(2);
    snapshot
        .conversation
        .timeline
        .push(TimelineItem::Message(NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::ToolCall {
                id: "tool".into(),
                name: "read".into(),
                arguments: json!({"path":"fixture.rs"}).into(),
                argument_buffer: String::new(),
            }],
            json!({}),
        )));
    let mut owner = Transcripts::default();
    let before = owner.project(&service, &snapshot);
    snapshot.conversation.tool_timings.insert(
        "tool".into(),
        ObservedToolTiming {
            tool_name: "read".into(),
            timing: ActivityTiming::Completed {
                elapsed: std::time::Duration::from_millis(42),
            },
        },
    );
    let mut activity = ActivityItem::new(
        "tool".into(),
        "read".into(),
        ActivityKind::Tool,
        ActivityState::Failed,
        None,
    );
    activity.output = Some(vec![ContentBlock::Text("complete exact output".into())]);
    activity.output_final = true;
    activity.execution_duration = Some(std::time::Duration::from_millis(42));
    snapshot
        .conversation
        .activities
        .insert("tool".into(), activity);
    let after = owner.project(&service, &snapshot);
    assert_eq!(after.as_ref(), &reference(&owner, &snapshot));
    assert!(after[0].same_record(&before[0]));
    assert!(
        after[1].same_record(&before[1]),
        "standalone commentary retains allocation"
    );
    assert!(
        !after[2].same_record(&before[2]),
        "changed tool updates its work header"
    );
    let tool = after
        .iter()
        .flat_map(|row| std::iter::once(row).chain(row.children.iter()))
        .find(|row| !row.group && row.activity_state == Some(ActivityState::Failed))
        .unwrap();
    // An observed failed state is distinct from a result-owned error payload.
    // Keep both facts, rather than inferring the latter from the former.
    assert!(!tool.error);
    assert_eq!(
        tool.execution_duration,
        Some(std::time::Duration::from_millis(42))
    );
    assert!(
        tool.sections
            .iter()
            .any(|section| section.text.as_ref() == "complete exact output")
    );
    assert!(!before.iter().any(|row| row.same_record(tool)));
}

#[test]
fn local_user_row_transfers_exact_rowid_to_confirmed_message() {
    let (service, mut snapshot) = fixture(0);
    let mut owner = Transcripts::default();
    let local = crate::controller::LocalMessageView {
        id: "local-1".into(),
        wire_client_message_id: "local-1".into(),
        key: snapshot.key.clone(),
        service: service.clone(),
        text: "hello optimistic".into(),
        images: vec![],
        files: vec![],
        created_at_ms: 1000,
        state: crate::controller::LocalDeliveryState::Sending,
        baseline_user_count: 0,
    };

    let (sending_rows, _, confirmed) =
        owner.project_committed_with_local(&service, &snapshot, &[], (0, 0), 1, &[local.clone()]);
    assert!(confirmed.is_empty());
    assert_eq!(sending_rows.len(), 1);
    let local_id = sending_rows[0].id;
    assert_eq!(
        sending_rows[0].delivery_state,
        Some(rows::RowDeliveryState::Sending)
    );
    assert_eq!(
        sending_rows[0].client_message_id.as_deref(),
        Some("local-1")
    );

    // Now the confirmed user message arrives with matching client_message_id.
    let mut confirmed_msg = NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("hello optimistic".into())],
        json!({}),
    );
    confirmed_msg.source_entry_id = Some("entry-u1".into());
    confirmed_msg.client_message_id = Some("local-1".into());
    let mut next_state = ConversationState::default();
    next_state
        .timeline
        .push(TimelineItem::HistoryMessage(confirmed_msg));
    next_state.timeline_sequences.push(Some(1));
    snapshot.conversation = ConversationSnapshot::from(&next_state);
    snapshot.transcript.sources = 2;

    let (confirmed_rows, _, confirmed) =
        owner.project_committed_with_local(&service, &snapshot, &[], (0, 0), 1, &[local]);
    assert_eq!(confirmed, vec!["local-1".to_owned()]);
    assert_eq!(confirmed_rows.len(), 1);
    assert_eq!(
        confirmed_rows[0].id, local_id,
        "RowId must stay identical across confirmation"
    );
    assert_eq!(confirmed_rows[0].delivery_state, None);
}
