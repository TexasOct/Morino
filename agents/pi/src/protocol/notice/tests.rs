use super::*;
use crate::protocol::normalize_message;

#[test]
fn supervisor_notice_validates_only_native_custom_provenance_and_preserves_source() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/supervisor-request.json"
    ))
    .unwrap();
    for role in ["custom", "user", "assistant", "system", "toolResult"] {
        let mut raw = fixture.clone();
        raw["role"] = Value::String(role.into());
        let message = normalize_message(raw.clone());
        assert_eq!(message.supervisor_notice.is_some(), role == "custom");
        assert_eq!(message.raw, raw);
        assert_eq!(
            message.details.as_ref().map(|raw| raw.value()).as_deref(),
            Some(&fixture["details"])
        );
        if role == "custom" {
            assert_eq!(message.state, None, "supervisor notices have no outcome");
        }
    }
    for field in [
        "requestId",
        "reason",
        "runId",
        "agent",
        "childIndex",
        "requestBody",
        "replyHint",
    ] {
        let mut raw = fixture.clone();
        raw["role"] = Value::String("custom".into());
        raw["details"].as_object_mut().unwrap().remove(field);
        assert!(
            normalize_message(raw).supervisor_notice.is_none(),
            "missing {field}"
        );
    }
}

#[test]
fn supervisor_notice_rejects_nontext_native_content_without_hiding_source() {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/supervisor-request.json"
    ))
    .unwrap();
    for content in [
        serde_json::json!(42),
        serde_json::json!({}),
        serde_json::json!([{"type":"image","data":"opaque"}]),
    ] {
        let mut raw = fixture.clone();
        raw["role"] = Value::String("custom".into());
        raw["content"] = content;
        let message = normalize_message(raw.clone());
        assert!(message.supervisor_notice.is_none());
        assert_eq!(message.raw, raw);
    }
}
