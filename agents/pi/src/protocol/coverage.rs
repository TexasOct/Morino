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
mod tests;
