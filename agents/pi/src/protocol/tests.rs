use octarium_domain::session::message::{
    ContentBlock, ExtensionMethod, ExtensionNotificationLevel, ExtensionRequest, MessageDelta,
    MessageRole, MessageVisibility,
};
use serde_json::{Value, json};

use super::*;

fn decoded_event(record: &DecodedRecord) -> Option<&PiEvent> {
    match record {
        DecodedRecord::Event(event) => Some(event),
        DecodedRecord::Response(_) | DecodedRecord::Unknown(_) => None,
    }
}

fn frame_event(frame: &FrameResult) -> Option<&PiEvent> {
    match frame {
        FrameResult::Record(record) => decoded_event(record),
        FrameResult::Malformed { .. } | FrameResult::Oversized => None,
    }
}

#[test]
fn decoder_handles_fragmented_crlf_and_multiple_records() {
    let mut decoder = JsonlDecoder::new(1024);
    assert!(decoder.push(b"{\"type\":\"agent_").is_empty());
    let records = decoder.push(b"start\"}\r\n{\"type\":\"agent_settled\"}\n");
    assert_eq!(records.len(), 2);
    assert!(matches!(
        frame_event(&records[0]),
        Some(PiEvent::AgentStart)
    ));
    assert!(matches!(
        frame_event(&records[1]),
        Some(PiEvent::AgentSettled)
    ));
}

#[test]
fn malformed_record_does_not_block_the_next_record() {
    let mut decoder = JsonlDecoder::new(1024);
    let records = decoder.push(b"not-json\n{\"type\":\"agent_start\"}\n");
    assert!(matches!(records[0], FrameResult::Malformed { .. }));
    assert!(matches!(
        frame_event(&records[1]),
        Some(PiEvent::AgentStart)
    ));
}

#[test]
fn unicode_line_separator_is_not_a_record_boundary() {
    let mut decoder = JsonlDecoder::new(1024);
    assert!(
        decoder
            .push("{\"text\":\"a\u{2028}b\"}".as_bytes())
            .is_empty()
    );
    let records = decoder.push(b"\n");
    assert_eq!(records.len(), 1);
}

#[test]
fn oversized_record_is_discarded_until_lf() {
    let mut decoder = JsonlDecoder::new(8);
    assert_eq!(decoder.push(b"123456789"), vec![FrameResult::Oversized]);
    let records = decoder.push(b"discard\n{\"x\":1}\n");
    assert!(matches!(
        records[0],
        FrameResult::Record(DecodedRecord::Unknown(_))
    ));
}

#[test]
fn unknown_event_and_content_are_preserved() {
    let raw = json!({"type":"future_event","payload":{"answer":42}});
    assert_eq!(
        decode_record(raw.clone()),
        DecodedRecord::Event(Box::new(PiEvent::Unknown(raw)))
    );

    let message = normalize_message(json!({
        "role":"future_role",
        "content":[{"type":"future_block","value":42}]
    }));
    assert!(matches!(message.role, MessageRole::Unknown(_)));
    assert!(matches!(message.blocks[0], ContentBlock::Unknown(_)));
}

#[test]
fn normalization_projects_visibility_and_custom_metadata() {
    let system = normalize_message(json!({"role":"system","content":"prompt"}));
    assert_eq!(system.visibility, MessageVisibility::Hidden);

    let hidden = normalize_message(json!({
        "role":"custom",
        "customType":"private-context",
        "content":"hidden",
        "display":false,
        "details":{"answer":42}
    }));
    assert_eq!(hidden.visibility, MessageVisibility::Hidden);
    assert_eq!(hidden.custom_type.as_deref(), Some("private-context"));
    assert_eq!(hidden.details, Some(json!({"answer":42}).into()));

    let visible = normalize_message(json!({"role":"custom","content":"visible"}));
    assert_eq!(visible.visibility, MessageVisibility::Visible);
}

#[test]
fn message_delta_uses_nested_assistant_event() {
    let record = decode_record(json!({
        "type":"message_update",
        "assistantMessageEvent":{
            "type":"text_delta",
            "contentIndex":2,
            "delta":"hello"
        }
    }));
    assert!(matches!(
        decoded_event(&record),
        Some(PiEvent::MessageUpdate {
            delta: MessageDelta::Text { index: 2, delta }
        }) if delta == "hello"
    ));
}

#[test]
fn current_summarization_retry_events_are_decoded() {
    for kind in [
        "summarization_retry_scheduled",
        "summarization_retry_attempt_start",
    ] {
        let record = decode_record(json!({"type":kind}));
        assert!(matches!(
            decoded_event(&record),
            Some(PiEvent::RetryStart { .. })
        ));
    }
    let finished = decode_record(json!({"type":"summarization_retry_finished"}));
    assert!(matches!(
        decoded_event(&finished),
        Some(PiEvent::RetryEnd { success: true, .. })
    ));
}

#[test]
fn compaction_end_uses_the_current_result_contract() {
    let record = decode_record(json!({
        "type":"compaction_end",
        "result":null,
        "aborted":true,
        "willRetry":false,
        "errorMessage":"cancelled"
    }));
    assert!(matches!(
        decoded_event(&record),
        Some(PiEvent::CompactionEnd {
            result: None,
            aborted: true,
            will_retry: false,
            error_message: Some(message),
            ..
        }) if message == "cancelled"
    ));
}

#[test]
fn extension_fire_and_forget_methods_are_not_dialogs() {
    let cases = [
        (json!({"method":"notify", "message":"done"}), "notify"),
        (json!({"method":"setStatus", "statusKey":"x"}), "status"),
        (json!({"method":"setWidget", "widgetKey":"x"}), "widget"),
        (json!({"method":"setTitle", "title":"x"}), "title"),
        (json!({"method":"set_editor_text", "text":"x"}), "editor"),
    ];
    for (mut fields, expected) in cases {
        fields["type"] = Value::String("extension_ui_request".into());
        let event = decode_record(fields);
        let matches_expected = matches!(
            (expected, decoded_event(&event)),
            ("notify", Some(PiEvent::ExtensionNotification { .. }))
                | ("status", Some(PiEvent::ExtensionStatus { .. }))
                | ("widget", Some(PiEvent::ExtensionWidget { .. }))
                | ("title", Some(PiEvent::ExtensionTitle { .. }))
                | ("editor", Some(PiEvent::ExtensionEditorText { .. }))
        );
        assert!(matches_expected, "{expected} was decoded as a dialog");
    }
}

#[test]
fn extension_notification_levels_are_typed_and_preserve_unknown_values() {
    let cases = [
        (None, ExtensionNotificationLevel::Info),
        (Some("info"), ExtensionNotificationLevel::Info),
        (Some("warning"), ExtensionNotificationLevel::Warning),
        (Some("error"), ExtensionNotificationLevel::Error),
        (Some("INFO"), ExtensionNotificationLevel::Info),
        (Some("WaRnInG"), ExtensionNotificationLevel::Warning),
        (Some("ERROR"), ExtensionNotificationLevel::Error),
        (
            Some("Custom-Severity"),
            ExtensionNotificationLevel::Unknown("Custom-Severity".into()),
        ),
    ];
    for (notify_type, expected) in cases {
        let mut raw = json!({
            "type":"extension_ui_request",
            "method":"notify",
            "message":"exact message"
        });
        if let Some(value) = notify_type {
            raw["notifyType"] = json!(value);
        }
        let record = decode_record(raw.clone());
        assert!(
            matches!(
                decoded_event(&record),
                Some(PiEvent::ExtensionNotification { message, level, raw: preserved })
                    if message == "exact message" && level == &expected && preserved == &raw
            ),
            "notifyType {notify_type:?}"
        );
    }
}

#[test]
fn extension_input_fields_are_preserved() {
    let input = decode_record(json!({
        "type":"extension_ui_request",
        "id":"input-1",
        "method":"input",
        "placeholder":"type here",
        "timeout":1000
    }));
    assert!(matches!(
        decoded_event(&input),
        Some(PiEvent::ExtensionRequest(ExtensionRequest {
            method: ExtensionMethod::Input,
            placeholder: Some(placeholder),
            timeout_ms: Some(1000),
            ..
        })) if placeholder == "type here"
    ));

    let editor = decode_record(json!({
        "type":"extension_ui_request",
        "id":"editor-1",
        "method":"editor",
        "prefill":"existing text"
    }));
    assert!(matches!(
        decoded_event(&editor),
        Some(PiEvent::ExtensionRequest(ExtensionRequest {
            method: ExtensionMethod::Editor,
            prefill: Some(prefill),
            ..
        })) if prefill == "existing text"
    ));
}
