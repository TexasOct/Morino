//! Unit tests for the `morino-ui-sessions/native` bridge DTOs, delta engine, and fallback behavior.

use std::sync::Arc;

use morino_api::{BackendId, SessionKey, WorkspaceKey};
use morino_domain::{ActivityState, SessionId, workspace::WorkspaceId};
use morino_ui_text::native::ReadingKind;

use super::{
    MorinoSessions, compute_transcript_delta, projection,
    types::{SessionBridgeCommand, TranscriptRowDto},
};
use crate::message::{
    presentation::DisplayKey,
    rows::{
        ActivityVisual, RowId, RowPresentation, RowRecord, Section, SectionPresentation,
        TranscriptRow,
    },
};

fn sample_key() -> SessionKey {
    SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("local").expect("backend id"),
            workspace: WorkspaceId::new(),
        },
        session: SessionId::new("test-session"),
    }
}

fn sample_row(id: &str, text: &str) -> TranscriptRowDto {
    TranscriptRowDto {
        id: id.to_owned(),
        presentation: "assistant".to_owned(),
        activity_visual: "other".to_owned(),
        activity_state: None,
        alert_tone: None,
        group: false,
        disclosure: false,
        expandable: false,
        error: false,
        repeat_count: 1,
        title: text.to_owned(),
        summary: String::new(),
        status: String::new(),
        activity_status: String::new(),
        accessibility_label: text.to_owned(),
        sent_at_text: None,
        work_started_at_ms: None,
        work_footer: false,
        execution_duration_text: None,
        turn_break_after: false,
        reply_copy_text: Some(text.to_owned()),
        reply_timestamp: None,
        sections: Vec::new(),
        children: Vec::new(),
        status_is_activity: false,
        status_only: false,
        compact_info: false,
        command_group: false,
        delivery_state: "confirmed".to_owned(),
        delivery_error: None,
        client_message_id: None,
        local_created_at_ms: None,
    }
}

#[test]
fn unavailable_snapshots_return_typed_dtos() {
    let ws = MorinoSessions::workspace_snapshot();
    assert!(!ws.connected);
    assert!(ws.create_disabled);
    assert!(ws.sessions.is_empty());

    let key = serde_json::to_string(&sample_key()).expect("session key json");
    let session = MorinoSessions::session_snapshot(key);
    assert_eq!(session.status, "disconnected");
    assert!(session.rows.is_empty());

    let draft = MorinoSessions::draft_snapshot(None);
    assert!(!draft.connected);
    assert!(!draft.busy);
    assert_eq!(draft.reset_seq, 0);
}

#[test]
fn dispatch_rejects_malformed_json_gracefully() {
    let res = MorinoSessions::dispatch("{not valid".to_owned());
    assert!(!res.ok);
    assert!(res.error.is_some());
}

#[test]
fn command_enum_uses_camelcase_tagged_schema() {
    let key = serde_json::to_string(&sample_key()).expect("key json");
    let raw = serde_json::json!({
        "type": "composerSend",
        "sessionKeyJson": key,
    })
    .to_string();
    let parsed: SessionBridgeCommand = serde_json::from_str(&raw).expect("parse command");
    assert!(matches!(parsed, SessionBridgeCommand::ComposerSend { .. }));
}

#[test]
fn transcript_delta_covers_initial_unchanged_patch_append_and_reset() {
    let r1 = sample_row("1", "one");
    let r2 = sample_row("2", "two");
    let r2_stream = sample_row("2", "two streaming");
    let r3 = sample_row("3", "three");
    let r0 = sample_row("0", "older");

    // Initial load: reset with all rows.
    let initial = compute_transcript_delta(None, &[r1.clone(), r2.clone()], 1);
    assert!(initial.reset);
    assert!(!initial.unchanged);
    assert_eq!(initial.total, 2);
    assert_eq!(initial.tail_rows.len(), 2);

    // Unchanged fast-path.
    let unchanged = compute_transcript_delta(Some(&[r1.clone(), r2.clone()]), &[r1.clone(), r2.clone()], 1);
    assert!(unchanged.unchanged);
    assert!(!unchanged.reset);
    assert!(unchanged.patches.is_empty());
    assert!(unchanged.tail_rows.is_empty());

    // Single-row streaming patch in place.
    let patched = compute_transcript_delta(
        Some(&[r1.clone(), r2.clone()]),
        &[r1.clone(), r2_stream.clone()],
        2,
    );
    assert!(!patched.unchanged);
    assert!(!patched.reset);
    assert_eq!(patched.patches.len(), 1);
    assert_eq!(patched.patches[0].index, 1);
    assert_eq!(patched.patches[0].row.title, "two streaming");
    assert!(patched.tail_rows.is_empty());

    // Tail append with prefix preserved (and in-place patch of row 2).
    let appended = compute_transcript_delta(
        Some(&[r1.clone(), r2.clone()]),
        &[r1.clone(), r2_stream.clone(), r3.clone()],
        3,
    );
    assert!(!appended.unchanged);
    assert!(!appended.reset);
    assert_eq!(appended.patch_start, 2);
    assert_eq!(appended.tail_rows.len(), 1);
    assert_eq!(appended.tail_rows[0].id, "3");
    assert_eq!(appended.patches.len(), 1);
    assert_eq!(appended.patches[0].index, 1);

    // History prepend changes leading IDs -> full reset.
    let prepended = compute_transcript_delta(
        Some(&[r1.clone(), r2.clone()]),
        &[r0, r1, r2],
        4,
    );
    assert!(prepended.reset);
    assert_eq!(prepended.tail_rows.len(), 3);
}

#[test]
fn transcript_row_projection_preserves_structure_and_turn_breaks() {
    let user_row = TranscriptRow::from_test_record(RowRecord {
        id: RowId::new(7, DisplayKey(1)),
        presentation: RowPresentation::User,
        activity_visual: ActivityVisual::Other,
        alert: None,
        title: String::new(),
        status: String::new(),
        status_is_activity: false,
        compact_info: false,
        status_only: false,
        command_group: false,
        activity_state: None,
        activity_status: String::new(),
        execution_duration: None,
        summary: String::new(),
        expandable: false,
        disclosure: false,
        sources: Vec::new(),
        accessibility_label: String::new(),
        error: false,
        repeat_count: 1,
        sections: vec![Section {
            key: (RowId::new(7, DisplayKey(1)), None, 0, 0),
            presentation: SectionPresentation::Body,
            streaming: false,
            label: String::new(),
            text: Arc::from("Hello"),
            kind: ReadingKind::Plain,
            formatted: None,
            markdown_context: None,
            image: None,
            file: None,
        }],
        sent_at: None,
        work_started_at: None,
        work_footer: false,
        group: false,
        children: Vec::new(),
        delivery_state: None,
        delivery_error: None,
        client_message_id: None,
        local_created_at_ms: None,
    });
    let assistant_row = TranscriptRow::from_test_record(RowRecord {
        id: RowId::new(7, DisplayKey(2)),
        presentation: RowPresentation::Assistant,
        activity_visual: ActivityVisual::Tool,
        alert: None,
        title: "Read file".to_owned(),
        status: String::new(),
        status_is_activity: false,
        compact_info: false,
        status_only: false,
        command_group: false,
        activity_state: Some(ActivityState::Succeeded),
        activity_status: String::new(),
        execution_duration: None,
        summary: "Cargo.toml".to_owned(),
        expandable: true,
        disclosure: true,
        sources: Vec::new(),
        accessibility_label: "Read file".to_owned(),
        error: false,
        repeat_count: 1,
        sections: vec![Section {
            key: (RowId::new(7, DisplayKey(2)), None, 0, 0),
            presentation: SectionPresentation::Code,
            streaming: false,
            label: "Output".to_owned(),
            text: Arc::from("[package]"),
            kind: ReadingKind::Code(Some("toml".to_owned())),
            formatted: None,
            markdown_context: None,
            image: None,
            file: None,
        }],
        sent_at: None,
        work_started_at: None,
        work_footer: false,
        group: false,
        children: Vec::new(),
        delivery_state: None,
        delivery_error: None,
        client_message_id: None,
        local_created_at_ms: None,
    });

    let dtos = projection::project_transcript_rows(&[user_row, assistant_row]);
    assert_eq!(dtos.len(), 2);
    assert!(dtos[0].turn_break_after);
    assert_eq!(dtos[0].presentation, "user");
    assert!(!dtos[1].turn_break_after);
    assert_eq!(dtos[1].activity_visual, "tool");
    assert_eq!(dtos[1].activity_state.as_deref(), Some("succeeded"));
    assert_eq!(dtos[1].reply_copy_text.as_deref(), Some("[package]"));
    assert_eq!(dtos[1].sections[0].code_language.as_deref(), Some("toml"));
    assert!(!dtos[1].status_is_activity);
    assert!(!dtos[1].status_only);
    assert!(!dtos[1].compact_info);
    assert!(!dtos[1].command_group);
    assert_eq!(dtos[0].delivery_state, "confirmed");
    assert_eq!(dtos[1].delivery_state, "confirmed");
}

#[test]
fn sending_to_confirmed_delta_is_sparse_patch_not_reset() {
    let mut sending = projection::project_transcript_rows(&[TranscriptRow::from_test_record(
        RowRecord {
            id: RowId::new(9, DisplayKey(10)),
            presentation: RowPresentation::User,
            activity_visual: ActivityVisual::Other,
            alert: None,
            title: String::new(),
            status: String::new(),
            status_is_activity: false,
            compact_info: false,
            status_only: false,
            command_group: false,
            activity_state: None,
            activity_status: String::new(),
            execution_duration: None,
            summary: String::new(),
            expandable: false,
            disclosure: false,
            sources: Vec::new(),
            accessibility_label: String::new(),
            error: false,
            repeat_count: 1,
            sections: Vec::new(),
            sent_at: None,
            work_started_at: None,
            work_footer: false,
            group: false,
            children: Vec::new(),
            delivery_state: Some(crate::message::rows::RowDeliveryState::Sending),
            delivery_error: None,
            client_message_id: Some("local-9".to_owned()),
            local_created_at_ms: Some(1234),
        },
    )]);
    assert_eq!(sending[0].delivery_state, "sending");
    let mut confirmed = sending.clone();
    confirmed[0].delivery_state = "confirmed".to_owned();
    confirmed[0].client_message_id = None;
    confirmed[0].local_created_at_ms = None;

    let delta = super::cache::compute_transcript_delta(Some(&sending), &confirmed, 2);
    assert!(!delta.reset, "confirmation must patch in place without resetting list");
    assert_eq!(delta.patches.len(), 1);
    assert_eq!(delta.patches[0].index, 0);
    assert_eq!(delta.patches[0].row.delivery_state, "confirmed");
    assert_eq!(delta.patches[0].row.id, sending[0].id);
    sending.clear();
}

#[test]
fn composer_stays_present_across_dormant_to_running_incarnation_transition() {
    use morino_api::ServiceId;
    use morino_domain::RuntimeState;
    use morino_ui_core::runtime::scope::ScopeStamp;
    use morino_ui_surface::plugin::{DemandLedger, ServiceContainer};
    use nsh_core::element::reactive::{Runtime, create_root};

    use crate::{
        reading::row::{RowRecord, SessionRow},
        surface::SessionBinding,
    };

    let key = sample_key();
    let runtime = Runtime::default();
    let _entered = runtime.enter();
    let (owner, ()) = create_root(|| {
        let binding = SessionBinding::new(None);
        binding.scope.set(ScopeStamp {
            request: 1,
            workspace: Some(key.workspace.clone()),
            service: Some(ServiceId {
                backend: key.workspace.backend.clone(),
                epoch: 1,
            }),
            ..Default::default()
        });

        let make_row = |incarnation: Option<u64>, state: RuntimeState| {
            SessionRow::from_record(RowRecord {
                key: key.clone(),
                title: "Dormant test".to_owned(),
                state,
                revision: 1,
                generation: incarnation,
                incarnation,
                transcript: Arc::new(Vec::new()),
                reading_namespace: 1,
                composer: Default::default(),
                completion: Default::default(),
                agent: Default::default(),
                session_settings: Default::default(),
                subagents: Default::default(),
                stop: Default::default(),
                queue: Default::default(),
                recovery_status: String::new(),
                permissions: Vec::new(),
                extension: None,
                permission_timeout: None,
                history_error: None,
            })
        };

        binding.window.store.update(|store| {
            store.rows = vec![make_row(None, RuntimeState::Dormant)];
        });

        super::install_runtime(
            binding.clone(),
            DemandLedger::default(),
            ServiceContainer::default(),
        );
        super::TSX_READING_TOKENS.with(|tokens| {
            tokens.borrow_mut().insert("reader-1".to_owned(), key.clone());
        });

        super::with_runtime(|rt| {
            super::refresh_cache(rt);
            let meta = projection::project_session_meta(rt, &key, 1, 0);
            assert!(
                meta.composer.is_some(),
                "dormant session must expose composer before agent starts"
            );
        });
        super::BRIDGE_CACHE.with(|cache| {
            assert!(
                cache
                    .borrow()
                    .sessions
                    .get(&key)
                    .is_some_and(|entry| entry.meta.composer.is_some()),
                "cached dormant snapshot must include composer"
            );
        });

        for next_incarnation in [Some(1), Some(2)] {
            binding.window.store.update(|store| {
                store.rows = vec![make_row(next_incarnation, RuntimeState::Starting)];
            });
            binding
                .window
                .store
                .with_untracked(|store| binding.window.collect_retired_composers(&store.rows));
            super::with_runtime(|rt| {
                super::refresh_cache(rt);
                let meta = projection::project_session_meta(rt, &key, 1, 0);
                assert!(
                    meta.composer.is_some(),
                    "composer must stay present across incarnation {next_incarnation:?}"
                );
            });
            super::BRIDGE_CACHE.with(|cache| {
                assert!(
                    cache
                        .borrow()
                        .sessions
                        .get(&key)
                        .is_some_and(|entry| entry.meta.composer.is_some()),
                    "cached snapshot must keep composer across incarnation {next_incarnation:?}"
                );
            });
        }

        super::clear_runtime();
    });
    owner.dispose();
}
