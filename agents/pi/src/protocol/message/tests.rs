use octarium_domain::session::message::{ContentBlock, MessageVisibility};
use serde_json::json;

use super::*;
use crate::protocol::normalize_message;

#[test]
fn message_wire_preserves_error_text_and_tolerates_missing_details() {
    for error in [
        json!("\tUpstream HTTP/2 stream failed\n"),
        json!(""),
        json!("  "),
        Value::Null,
        json!(42),
        json!({}),
    ] {
        let raw =
            json!({"role":"assistant","content":[],"stopReason":"error","errorMessage":error});
        let message = normalize_message(raw.clone());
        assert_eq!(message.error_message.as_deref(), error.as_str());
        assert_eq!(message.stop_reason.as_deref(), Some("error"));
        assert!(message.was_failed());
        assert_eq!(message.raw, raw);
    }
    for raw in [
        json!({"role":"assistant","errorMessage":"failure"}),
        json!({"role":"assistant","isError":true}),
    ] {
        assert!(normalize_message(raw).was_failed());
    }
    for raw in [
        json!({"role":"assistant","errorMessage":"  "}),
        json!({"role":"assistant","stopReason":"stop"}),
        json!({"role":"assistant","stopReason":"aborted","errorMessage":"cancelled"}),
    ] {
        assert!(!normalize_message(raw).was_failed());
    }
    for raw in [
        json!({"role":"toolResult","content":[],"errorMessage":"failed",
            "details":{"task":{"id":"task-1","name":"Build","status":"running"}}}),
        json!({"role":"toolResult","content":[],"isError":true,"stopReason":"aborted",
            "details":{"task":{"id":"task-1","name":"Build","status":"running"}}}),
    ] {
        assert!(normalize_message(raw).detached_tool.is_none());
    }
}

#[test]
fn message_wire_content_shapes_and_raw() {
    for (content, summary, expected) in [
        (
            json!("hello"),
            json!("fallback"),
            vec![ContentBlock::Text("hello".into())],
        ),
        (json!([]), json!("fallback"), vec![]),
        (
            json!([{"type":"text","text":"ok"}, {"type":"future"}, 3]),
            Value::Null,
            vec![
                ContentBlock::Text("ok".into()),
                ContentBlock::Unknown(json!({"type":"future"}).into()),
                ContentBlock::Unknown(json!(3).into()),
            ],
        ),
        (
            json!({}),
            json!("fallback"),
            vec![ContentBlock::Text("fallback".into())],
        ),
        (json!(false), json!(2), vec![]),
        (
            Value::Null,
            json!("fallback"),
            vec![ContentBlock::Text("fallback".into())],
        ),
    ] {
        let raw =
            json!({"role":"user","content":content,"summary":summary,"details":null,"extra":[1]});
        let message = normalize_message(raw.clone());
        assert_eq!(message.blocks, expected);
        assert_eq!(message.details, Some(Value::Null.into()));
        assert_eq!(message.raw, raw);
    }
    assert_eq!(
        normalize_message(json!({"summary":"missing"})).blocks,
        vec![ContentBlock::Text("missing".into())]
    );
    for raw in [
        Value::Null,
        json!([]),
        json!(["system", "hidden"]),
        json!(5),
        json!("literal"),
    ] {
        let message = normalize_message(raw.clone());
        assert_eq!(message.raw, raw);
        assert_eq!(message.role, MessageRole::Unknown("unknown".into()));
        assert!(message.blocks.is_empty());
        assert_eq!(message.details, None);
    }
}

#[test]
fn message_wire_roles_visibility_and_tolerant_fields() {
    for (role, expected) in [
        (json!("future"), MessageRole::Unknown("future".into())),
        (json!(42), MessageRole::Unknown("unknown".into())),
        (json!(0), MessageRole::Unknown("unknown".into())),
        (
            json!({"system":null}),
            MessageRole::Unknown("unknown".into()),
        ),
        (Value::Null, MessageRole::Unknown("unknown".into())),
        (json!("custom"), MessageRole::Custom("Extension".into())),
    ] {
        let raw = json!({"role":role,"customType":42,"toolCallId":false,"toolName":[],"isError":"true","stopReason":{},"details":{"keep":true}});
        let message = normalize_message(raw.clone());
        assert_eq!(message.role, expected);
        assert_eq!(message.tool_call_id, None);
        assert_eq!(message.tool_name, None);
        assert_eq!(message.stop_reason, None);
        assert!(!message.is_error);
        assert_eq!(message.details, Some(json!({"keep":true}).into()));
        assert_eq!(message.raw, raw);
    }
    for display in [
        Value::Null,
        json!(true),
        json!("false"),
        json!(0),
        json!({}),
    ] {
        assert_eq!(
            normalize_message(json!({"role":"user","display":display})).visibility,
            MessageVisibility::Visible
        );
        assert_eq!(
            normalize_message(json!({"role":"system","display":display})).visibility,
            MessageVisibility::Hidden
        );
    }
    assert_eq!(
        normalize_message(json!({"role":"user","display":false})).visibility,
        MessageVisibility::Hidden
    );
    let message = normalize_message(
        json!({"role":"custom","customType":"future.custom","stopReason":"future.stop","isError":true}),
    );
    assert_eq!(message.role, MessageRole::Custom("future.custom".into()));
    assert_eq!(message.stop_reason.as_deref(), Some("future.stop"));
    assert!(message.is_error);
    for raw in [json!("future"), json!(42), Value::Null] {
        let role: MessageRoleWire = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(serde_json::to_value(role).unwrap(), raw);
    }
}
