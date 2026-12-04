use serde_json::{Value, json};

use super::*;

mod adapter;

// Keep the migration assertions identical at the source-adapter seam. This test
// representation is generic JSON serialization, not a dependency on GPUI/UI.
struct JsonText {
    text: String,
}
struct Metadata {
    contents: Vec<JsonText>,
    owns_payload: bool,
}
impl std::ops::Deref for Metadata {
    type Target = [JsonText];
    fn deref(&self) -> &Self::Target {
        &self.contents
    }
}
fn metadata(
    raw: &Value,
    details: Option<&Value>,
    blocks: &[ContentBlock],
    role: &MessageRole,
) -> Metadata {
    let proof = prepare(raw, details, blocks, role);
    Metadata {
        contents: if proof.owns_payload() {
            vec![std::borrow::Cow::Borrowed(raw)]
        } else {
            proof.additional().iter().map(|raw| raw.value()).collect()
        }
        .into_iter()
        .map(|value| JsonText {
            text: serde_json::to_string_pretty(value.as_ref()).unwrap(),
        })
        .collect(),
        owns_payload: proof.owns_payload(),
    }
}
fn image(mime_type: Option<&str>, data: Option<&str>) -> ContentBlock {
    ContentBlock::Image {
        mime_type: mime_type.map(str::to_owned),
        data: data.map(str::to_owned),
    }
}
#[test]
fn compaction_metadata_does_not_repeat_the_represented_summary() {
    let summary = "## Context\n\nComplete summary\n";
    let raw = json!({"role":"compactionSummary", "summary":summary, "tokensBefore":8192});
    let blocks = vec![ContentBlock::Text(summary.into())];
    let result = metadata(&raw, None, &blocks, &MessageRole::CompactionSummary);
    assert!(!result.owns_payload);
    assert_eq!(result.contents.len(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result.contents[0].text).unwrap(),
        json!({"tokensBefore":8192})
    );
    let unmatched = metadata(
        &raw,
        None,
        &[ContentBlock::Text("different".into())],
        &MessageRole::CompactionSummary,
    );
    assert!(unmatched.contents[0].text.contains("Complete summary"));
}

#[test]
fn distinct_envelope_metadata_survives_without_a_second_payload() {
    let text = "full output with spaces\n\tcolumn";
    let blocks = vec![ContentBlock::Text(text.into())];
    let raw = json!({"role":"toolResult","content":[{"type":"text","text":text}],"details":{"exitCode":0,"nested":{"signal":null}},"timestamp":10});
    let sections = metadata(&raw, raw.get("details"), &blocks, &MessageRole::ToolResult);
    assert_eq!(sections.len(), 1);
    let remaining: serde_json::Value = serde_json::from_str(&sections[0].text).unwrap();
    assert_eq!(
        remaining,
        json!({"details":{"exitCode":0,"nested":{"signal":null}},"timestamp":10})
    );
    assert!(!sections[0].text.contains(text));
}

#[test]
fn equal_structured_details_are_omitted_but_distinct_values_remain() {
    let value = json!({"code":0});
    let blocks = vec![ContentBlock::Text(value.to_string())];
    let raw = json!({"role":"toolResult","content":[{"type":"text","text":value.to_string()}],"details":value});
    assert!(metadata(&raw, raw.get("details"), &blocks, &MessageRole::ToolResult).is_empty());
    let distinct = json!({"code":1});
    let content = metadata(&raw, Some(&distinct), &blocks, &MessageRole::ToolResult);
    assert_eq!(content.len(), 1);
    assert!(content[0].text.contains('1'));
}

#[test]
fn conflicting_envelope_and_normalized_details_both_survive() {
    let raw = json!({"role":"toolResult","content":[{"type":"text","text":"done"}],"details":{"rawOnly":7}});
    let details = json!({"normalizedOnly":9});
    let sections = metadata(
        &raw,
        Some(&details),
        &[ContentBlock::Text("done".into())],
        &MessageRole::ToolResult,
    );
    let values: Vec<serde_json::Value> = sections
        .iter()
        .map(|s| serde_json::from_str(&s.text).unwrap())
        .collect();
    assert!(
        values
            .iter()
            .any(|v| v.get("details") == raw.get("details"))
    );
    assert!(values.contains(&details));

    let sections = metadata(
        &raw,
        Some(&json!("done")),
        &[ContentBlock::Text("done".into())],
        &MessageRole::ToolResult,
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&sections[0].text)
            .unwrap()
            .get("details"),
        raw.get("details")
    );
}

#[test]
fn equal_plain_text_details_are_not_repeated() {
    let raw =
        json!({"role":"toolResult","content":[{"type":"text","text":"done"}],"details":"done"});
    assert!(
        metadata(
            &raw,
            Some(&json!("done")),
            &[ContentBlock::Text("done".into())],
            &MessageRole::ToolResult
        )
        .is_empty()
    );
    let text = "  { \"value\": 42 }\n";
    let message = crate::pi::protocol::normalize_message(
        json!({"role":"toolResult","content":[{"type":"text","text":text}]}),
    );
    assert_eq!(message.blocks, [ContentBlock::Text(text.into())]);
}

#[test]
fn unproven_envelope_keeps_complete_raw_representation() {
    let raw = json!({"role":"toolResult","content":[{"type":"unrecognized","text":"output","unknownMetadata":{"x":1}}]});
    let content = metadata(
        &raw,
        None,
        &[ContentBlock::Text("output".into())],
        &MessageRole::ToolResult,
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&content[0].text).unwrap(),
        raw
    );
}

#[test]
fn additional_block_metadata_preserves_positions_and_does_not_repeat_text() {
    let raw = json!({"role":"assistant","content":[{"type":"text","text":"first"},{"type":"text","text":"second","textSignature":"sig"}],"provider":"p"});
    let metadata = metadata(
        &raw,
        None,
        &[
            ContentBlock::Text("first".into()),
            ContentBlock::Text("second".into()),
        ],
        &MessageRole::Assistant,
    );
    assert!(!metadata.owns_payload);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&metadata[0].text).unwrap(),
        json!({"content":[{}, {"textSignature":"sig"}],"provider":"p"})
    );
}

#[test]
fn raw_role_mismatches_and_custom_roles_remain_available() {
    let raw = json!({"role":"provider-role","content":[{"type":"text","text":"done"}]});
    for role in [
        MessageRole::ToolResult,
        MessageRole::Custom("provider-role".into()),
    ] {
        let contents = metadata(&raw, None, &[ContentBlock::Text("done".into())], &role);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&contents[0].text).unwrap(),
            json!({"role":"provider-role"})
        );
    }
}

#[test]
fn image_content_correspondence_stays_conservative_on_any_mismatch() {
    let block = image(Some("image/png"), Some("AA=="));
    let raw = json!({
        "role": "toolResult",
        "content": [{"type": "image", "mimeType": "image/png", "data": "AA=="}],
    });
    let envelope = metadata(
        &raw,
        None,
        std::slice::from_ref(&block),
        &MessageRole::ToolResult,
    );
    assert!(!envelope.owns_payload);
    assert!(envelope.is_empty());

    for raw in [
        // The mime type, the payload or the block count disagree with the
        // normalized block, so the raw envelope must stay represented in full.
        json!({"role": "toolResult", "content": [{"type": "image", "mimeType": "image/jpeg", "data": "AA=="}]}),
        json!({"role": "toolResult", "content": [{"type": "image", "mimeType": "image/png", "data": "AQ=="}]}),
        json!({"role": "toolResult", "content": [
            {"type": "image", "mimeType": "image/png", "data": "AA=="},
            {"type": "text", "text": "extra"},
        ]}),
    ] {
        let envelope = metadata(
            &raw,
            None,
            std::slice::from_ref(&block),
            &MessageRole::ToolResult,
        );
        assert!(envelope.owns_payload, "{raw}");
        assert_eq!(envelope.len(), 1, "{raw}");
    }
}
