use octarium_domain::session::message::ContentBlock;
use serde_json::{Value, json};

use super::{ContentBlockWire, normalize_block};

#[test]
fn content_wire_normal_variants_and_spellings() {
    for (raw, expected) in [
        (
            json!({"type":"text","text":"hello","extra":true}),
            ContentBlock::Text("hello".into()),
        ),
        (
            json!({"type":"thinking","thinking":"reason"}),
            ContentBlock::Thinking("reason".into()),
        ),
        (
            json!({"type":"toolCall","id":"call","name":"bash","arguments":{"cmd":"pwd"}}),
            ContentBlock::ToolCall {
                id: "call".into(),
                name: "bash".into(),
                arguments: json!({"cmd":"pwd"}).into(),
                argument_buffer: String::new(),
            },
        ),
        (
            json!({"type":"image","mimeType":"image/png","data":"AA=="}),
            ContentBlock::Image {
                mime_type: Some("image/png".into()),
                data: Some("AA==".into()),
            },
        ),
    ] {
        let wire: ContentBlockWire = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(serde_json::to_value(&wire).unwrap()["type"], raw["type"]);
        assert_eq!(wire.into_block(), expected);
        assert_eq!(normalize_block(raw), expected);
    }
}

#[test]
fn content_wire_tolerates_missing_and_wrong_known_fields() {
    for malformed in [Value::Null, json!(false), json!(42), json!([]), json!({})] {
        assert_eq!(
            normalize_block(json!({"type":"text","text":malformed})),
            ContentBlock::Text(String::new())
        );
        assert_eq!(
            normalize_block(json!({"type":"thinking","thinking":malformed})),
            ContentBlock::Thinking(String::new())
        );
        assert_eq!(
            normalize_block(json!({"type":"image","mimeType":malformed,"data":malformed})),
            ContentBlock::Image {
                mime_type: None,
                data: None,
            }
        );
        assert_eq!(
            normalize_block(
                json!({"type":"toolCall","id":malformed,"name":malformed,"arguments":malformed})
            ),
            ContentBlock::ToolCall {
                id: String::new(),
                name: "unknown tool".into(),
                arguments: malformed.into(),
                argument_buffer: String::new(),
            }
        );
    }
    assert_eq!(
        normalize_block(json!({"type":"text"})),
        ContentBlock::Text(String::new())
    );
    assert_eq!(
        normalize_block(json!({"type":"thinking"})),
        ContentBlock::Thinking(String::new())
    );
    assert_eq!(
        normalize_block(json!({"type":"image"})),
        ContentBlock::Image {
            mime_type: None,
            data: None,
        }
    );
    // A non-string payload is dropped while the mime type survives, so the
    // placeholder keeps naming the declared format.
    assert_eq!(
        normalize_block(json!({"type":"image","mimeType":"image/png","data":42})),
        ContentBlock::Image {
            mime_type: Some("image/png".into()),
            data: None,
        }
    );
    assert_eq!(
        normalize_block(json!({"type":"toolCall"})),
        ContentBlock::ToolCall {
            id: String::new(),
            name: "unknown tool".into(),
            arguments: Value::Null.into(),
            argument_buffer: String::new(),
        }
    );
    for arguments in [json!("literal"), json!([1, null]), json!(true), json!(12)] {
        let ContentBlock::ToolCall {
            arguments: actual,
            name,
            ..
        } = normalize_block(json!({"type":"toolCall","name":"","arguments":arguments}))
        else {
            panic!("expected tool call")
        };
        assert_eq!(actual, arguments);
        assert_eq!(name, "");
    }
}

#[test]
fn content_wire_preserves_unknown_raw_payloads() {
    for raw in [
        Value::Null,
        json!(false),
        json!(42),
        json!("text"),
        json!([]),
        json!([{"type":"text"}]),
        json!({}),
        json!({"type":null,"extra":[1]}),
        json!({"type":12}),
        json!({"type":0}),
        json!({"type":[]}),
        json!({"type":"future","text":"keep","extras":{"nested":[null,true]}}),
    ] {
        assert_eq!(
            normalize_block(raw.clone()),
            ContentBlock::Unknown(raw.into())
        );
    }
}
