//! Pi envelope decomposition. This proof is prepared by the source adapter once
//! per message revision; downstream rendering never interprets these wire keys.
use serde_json::Value;

use crate::domain::session::message::{ContentBlock, MessageRole, PayloadCoverage};

pub(super) fn prepare(
    raw: &Value,
    details: Option<&Value>,
    blocks: &[ContentBlock],
    role: &MessageRole,
) -> PayloadCoverage {
    if blocks.iter().any(|block| represented_value(block, raw)) {
        return PayloadCoverage::normalized(
            details
                .filter(|value| *value != raw)
                .cloned()
                .into_iter()
                .collect(),
        );
    }
    let Some(map) = raw.as_object() else {
        let mut additional = if raw.is_null() {
            vec![]
        } else {
            vec![raw.clone()]
        };
        if let Some(details) = details.filter(|value| {
            *value != raw && !blocks.iter().any(|block| represented_value(block, value))
        }) {
            additional.push(details.clone());
        }
        return PayloadCoverage::normalized(additional);
    };
    let known = map.get("role").and_then(Value::as_str).is_some()
        || map.get("type").and_then(Value::as_str) == Some("message");
    if !known {
        return full_envelope(raw);
    }
    let represented_summary = matches!(role, MessageRole::CompactionSummary)
        && map
            .get("summary")
            .and_then(Value::as_str)
            .is_some_and(|text| matches!(blocks, [ContentBlock::Text(block)] if block == text));
    let mut content_remaining = None;
    if let Some(value) = map.get("content") {
        let remaining = match value {
            Value::String(text) if matches!(blocks, [ContentBlock::Text(block)] if block == text) => {
                Some(None)
            }
            Value::Array(values) if values.len() == blocks.len() => values
                .iter()
                .zip(blocks)
                .map(|(value, block)| block_metadata(value, block))
                .collect::<Option<Vec<_>>>()
                .map(|remaining| {
                    if remaining
                        .iter()
                        .all(|value| value.as_object().is_some_and(|value| value.is_empty()))
                    {
                        None
                    } else {
                        Some(Value::Array(remaining))
                    }
                }),
            _ => None,
        };
        match remaining {
            None => return full_envelope(raw),
            Some(None) => {}
            Some(Some(value)) => content_remaining = Some(value),
        }
    }
    let represented_role = match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::ToolResult => "toolResult",
        MessageRole::BashExecution => "bashExecution",
        MessageRole::BranchSummary => "branchSummary",
        MessageRole::CompactionSummary => "compactionSummary",
        MessageRole::Custom(_) | MessageRole::Unknown(_) => "",
    };
    // Clone only unrepresented metadata, never the already represented content
    // string/image payload just to immediately remove it from a full map copy.
    let mut distinct = serde_json::Map::new();
    for (key, value) in map {
        if key == "content"
            || key == "summary" && represented_summary
            || key == "role"
                && !represented_role.is_empty()
                && value.as_str() == Some(represented_role)
            || key == "type" && value.as_str() == Some("message")
            // These fields already have lossless neutral identity/outcome
            // slots. Only schema-valid values are represented; malformed or
            // future shapes remain inspectable residual evidence.
            || matches!(key.as_str(), "toolCallId" | "toolName") && value.is_string()
                && matches!(role, MessageRole::ToolResult)
            || key == "isError" && value.is_boolean()
            || key == "stopReason" && value.is_string()
            || key == "errorMessage" && (value.is_string() || value.is_null())
        {
            continue;
        }
        distinct.insert(key.clone(), value.clone());
    }
    if let Some(content) = content_remaining {
        distinct.insert("content".into(), content);
    }
    let distinct_from_payload = |details: &Value| {
        !blocks.iter().any(|block| match block {
            ContentBlock::ToolCall {
                arguments,
                argument_buffer,
                ..
            } => {
                arguments == details
                    && (argument_buffer.is_empty()
                        || serde_json::from_str::<Value>(argument_buffer)
                            .is_ok_and(|value| arguments == &value))
            }
            _ => represented_value(block, details),
        })
    };
    if distinct
        .get("details")
        .is_some_and(|value| !distinct_from_payload(value))
    {
        distinct.remove("details");
    }
    let mut extra = None;
    if let Some(details) = details.filter(|value| *value != raw && distinct_from_payload(value)) {
        match distinct.get("details") {
            Some(existing) if existing != details => extra = Some(details.clone()),
            None => {
                distinct.insert("details".into(), details.clone());
            }
            _ => {}
        }
    }
    let mut additional = if distinct.is_empty() {
        vec![]
    } else {
        vec![Value::Object(distinct)]
    };
    additional.extend(extra);
    PayloadCoverage::normalized(additional)
}

fn represented_value(block: &ContentBlock, value: &Value) -> bool {
    match block {
        ContentBlock::Unknown(raw) => raw == value,
        ContentBlock::Text(text) => {
            value.as_str() == Some(text)
                || serde_json::from_str::<Value>(text).is_ok_and(|parsed| &parsed == value)
        }
        _ => false,
    }
}

fn block_metadata(value: &Value, block: &ContentBlock) -> Option<Value> {
    if matches!(block, ContentBlock::Unknown(raw) if raw == value) {
        return Some(Value::Object(Default::default()));
    }
    let fields = value.as_object()?;
    let keys: &[&str] = match block {
        ContentBlock::Text(text)
            if value.get("type").and_then(Value::as_str) == Some("text")
                && value.get("text").and_then(Value::as_str) == Some(text) =>
        {
            &["type", "text"]
        }
        ContentBlock::Thinking(text)
            if value.get("type").and_then(Value::as_str) == Some("thinking")
                && value.get("thinking").and_then(Value::as_str) == Some(text) =>
        {
            &["type", "thinking"]
        }
        ContentBlock::ToolCall {
            id,
            name,
            arguments,
            ..
        } if value.get("type").and_then(Value::as_str) == Some("toolCall")
            && value.get("id").and_then(Value::as_str) == Some(id)
            && value.get("name").and_then(Value::as_str) == Some(name)
            && value
                .get("arguments")
                .is_some_and(|value| arguments == value) =>
        {
            &["type", "id", "name", "arguments"]
        }
        ContentBlock::Image { mime_type, data }
            if value.get("type").and_then(Value::as_str) == Some("image")
                && match (value.get("mimeType"), mime_type) {
                    (Some(Value::String(raw)), Some(mime)) => raw == mime,
                    (None, None) => true,
                    _ => false,
                }
                && match (value.get("data"), data) {
                    (Some(Value::String(raw)), Some(payload)) => raw == payload,
                    (None, None) => true,
                    _ => false,
                } =>
        {
            &["type", "mimeType", "data"]
        }
        _ => return None,
    };
    Some(Value::Object(
        fields
            .iter()
            .filter(|(key, _)| !keys.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    ))
}

fn full_envelope(raw: &Value) -> PayloadCoverage {
    if raw.get("content").is_some() {
        PayloadCoverage::source_envelope()
    } else {
        // Preserve legacy metadata-only behavior: the opaque value is retained,
        // but it does not acquire ownership of nonexistent normalized content.
        PayloadCoverage::normalized(vec![raw.clone()])
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    mod adapter {
        use serde_json::json;

        use crate::{
            domain::session::{
                history::SessionEntryKind,
                message::{ContentBlock, MessageRole},
            },
            pi::{history::entry::decode_history_batch, protocol::normalize_message},
        };

        #[test]
        fn live_and_saved_paths_share_coverage_without_rewriting_source() {
            let raw = json!({"role":"toolResult","toolCallId":"result","content":[
                {"type":"text","text":"  first\n\tcolumn\n"},
                {"type":"text","text":"second\n","futureBlockMetadata":{"kept":true}}
            ],"details":{"futureDetail":[1,2]},"futureEnvelope":7});
            let live = normalize_message(raw.clone());
            let history = decode_history_batch(
                json!({"entries":[{"id":"saved","type":"message","message":raw}]}),
            );
            let SessionEntryKind::Message(saved) = &history.entries[0].kind else {
                panic!("message")
            };
            assert_eq!(live.coverage, saved.coverage);
            assert_eq!(live.blocks, saved.blocks);
            assert_eq!(live.raw, raw);
            assert!(!live.coverage.owns_payload());
            let metadata = live.coverage.additional()[0].value();
            assert_eq!(
                metadata["content"],
                json!([{}, {"futureBlockMetadata":{"kept":true}}])
            );
            assert_eq!(metadata["futureEnvelope"], 7);
            assert_eq!(
                live.blocks[0],
                ContentBlock::Text("  first\n\tcolumn\n".into())
            );
        }

        #[test]
        fn unknown_content_is_source_preserved_and_bad_correspondence_is_not_guessed() {
            let raw = json!({"role":"toolResult","content":[{"type":"future","opaque":[1,2]}]});
            let message = normalize_message(raw.clone());
            assert_eq!(
                message.blocks,
                [ContentBlock::Unknown(raw["content"][0].clone().into())]
            );
            assert_eq!(message.raw, raw);
            // An Unknown block represents exactly its own value, so no payload repeats.
            assert!(!message.coverage.owns_payload());
            let wrong = super::super::prepare(
                &raw,
                None,
                &[ContentBlock::Text("not proved".into())],
                &MessageRole::ToolResult,
            );
            assert!(wrong.owns_payload());
            assert!(
                wrong.additional().is_empty(),
                "full source is borrowed, not duplicated"
            );
        }
    }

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
}
