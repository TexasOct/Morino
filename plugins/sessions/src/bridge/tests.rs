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
}
