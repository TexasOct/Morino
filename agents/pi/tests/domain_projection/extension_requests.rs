use std::time::Instant;

use octarium_domain::session::{
    conversation::{ConversationPhase, DiagnosticOrigin, TimelineItem},
    message::{ExtensionNotificationLevel, ExtensionRequest},
    projection::ConversationState,
};
use octarium_pi::protocol::{DecodedRecord, PiEvent, decode_record};
use serde_json::json;

#[test]
fn extension_notifications_project_to_typed_rows_not_diagnostics() {
    let mut state = ConversationState::default();
    let cases = [
        (None, ExtensionNotificationLevel::Info),
        (Some("info"), ExtensionNotificationLevel::Info),
        (Some("warning"), ExtensionNotificationLevel::Warning),
        (Some("error"), ExtensionNotificationLevel::Error),
        (
            Some("NeW-LeVeL"),
            ExtensionNotificationLevel::Unknown("NeW-LeVeL".into()),
        ),
    ];
    for (notify_type, level) in cases {
        let mut raw = json!({
            "type":"extension_ui_request",
            "method":"notify",
            "message":"unchanged text"
        });
        if let Some(value) = notify_type {
            raw["notifyType"] = json!(value);
        }
        let DecodedRecord::Event(event) = decode_record(raw) else {
            panic!("notification did not decode as a Pi event");
        };
        state.apply(*event);
        assert_eq!(
            state.timeline.last(),
            Some(&TimelineItem::Notification {
                message: "unchanged text".into(),
                level,
            })
        );
    }
    assert!(
        state
            .timeline
            .iter()
            .all(|item| matches!(item, TimelineItem::Notification { .. }))
    );
    state.apply(PiEvent::Diagnostic {
        message: "real failure".into(),
        origin: DiagnosticOrigin::Unspecified,
    });
    assert_eq!(
        state.timeline.last(),
        Some(&TimelineItem::Diagnostic {
            message: "real failure".into(),
            origin: DiagnosticOrigin::Unspecified,
        })
    );
}

#[test]
fn fire_and_forget_extension_updates_do_not_wait_or_block_archive() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::ExtensionStatus {
        key: "build".into(),
        text: Some("working".into()),
        raw: json!({}),
    });
    state.apply(PiEvent::ExtensionEditorText {
        text: "draft".into(),
        raw: json!({}),
    });
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert!(state.pending_extension_request.is_none());
    assert!(!state.blocks_archive());
    assert_eq!(state.extension_statuses["build"], "working");
    assert_eq!(state.drafts.prompt, "draft");
}

#[test]
fn dialog_timeout_expires_without_sending_a_late_response() {
    let mut state = ConversationState::default();
    state.apply(PiEvent::ExtensionRequest(ExtensionRequest {
        id: "request-1".into(),
        method: octarium_domain::session::message::ExtensionMethod::Confirm,
        title: Some("Continue?".into()),
        message: None,
        options: Vec::new(),
        placeholder: None,
        prefill: None,
        timeout_ms: Some(0),
        raw: json!({}),
    }));
    assert!(state.blocks_archive());
    assert!(state.expire_extension_request(Instant::now()));
    assert!(state.pending_extension_request.is_none());
    assert!(!state.blocks_archive());
}
