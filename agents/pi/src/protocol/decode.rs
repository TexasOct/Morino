use serde::Deserialize as _;
use serde_json::Value;

use super::{event::PiEvent, response::RpcResponseWire, rpc::DecodedRecord};
use crate::{
    domain::session::message::{ContentBlock, MessageRole, MessageVisibility, NormalizedMessage},
    pi::activity::{adapt_custom_message, adapt_tool_result},
};

pub fn decode_record(raw: Value) -> DecodedRecord {
    let Some(kind) = raw.get("type").and_then(Value::as_str).map(str::to_owned) else {
        return DecodedRecord::Unknown(raw);
    };

    if kind == "response" {
        return match serde_json::from_value::<RpcResponseWire>(raw.clone()) {
            Ok(wire) => DecodedRecord::Response(wire.into_response(raw)),
            Err(_) => DecodedRecord::Unknown(raw),
        };
    }

    DecodedRecord::Event(Box::new(decode_event(&kind, raw)))
}

fn decode_event(_kind: &str, raw: Value) -> PiEvent {
    serde_json::from_value::<super::EventWire>(raw.clone())
        .map(|wire| wire.into_event(raw.clone()))
        .unwrap_or(PiEvent::Unknown(raw))
}

pub fn normalize_message(raw: Value) -> NormalizedMessage {
    let wire = if raw.is_object() {
        super::MessageWire::deserialize(&raw).unwrap_or_default()
    } else {
        super::MessageWire::default()
    };
    let role = wire.role.into_role(wire.custom_type.as_deref());

    let visibility = if role == MessageRole::System || wire.display.as_bool() == Some(false) {
        MessageVisibility::Hidden
    } else {
        MessageVisibility::Visible
    };
    let title_eligible = matches!(
        &wire.content,
        Some(super::MessageContentWire::Text(_) | super::MessageContentWire::Blocks(_))
    );
    let blocks = match wire.content {
        Some(super::MessageContentWire::Text(text)) => vec![ContentBlock::Text(text)],
        Some(super::MessageContentWire::Blocks(values)) => {
            values.into_iter().map(normalize_block).collect()
        }
        _ => wire.summary.map(ContentBlock::Text).into_iter().collect(),
    };

    let detached_custom = adapt_custom_message(wire.custom_type.as_deref(), wire.details.as_ref());
    let coverage = super::coverage::prepare(&raw, wire.details.as_ref(), &blocks, &role);
    let model_identity = (raw["api"] != "pi-virtual")
        .then(|| {
            let model = raw["model"].as_str().filter(|model| !model.is_empty())?;
            let provider = raw["provider"]
                .as_str()
                .filter(|provider| !provider.is_empty())
                .map(str::to_owned);
            Some((model.to_owned(), provider))
        })
        .flatten();
    let context_tokens = context_tokens_from_usage(&raw);
    let mut message = NormalizedMessage::new(role, blocks, Value::Null);
    message.context_tokens = context_tokens;
    message.title_eligible &= title_eligible;
    message.model_identity = model_identity;
    if message.role == MessageRole::CompactionSummary {
        message.compaction_boundary = raw
            .get("firstKeptEntryId")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .zip(raw.get("tokensBefore").and_then(Value::as_u64))
            .map(
                |(id, tokens_before)| crate::domain::session::message::CompactionBoundary {
                    first_kept_entry_id: id.into(),
                    tokens_before,
                },
            );
    }
    message.supervisor_notice = super::notice::supervisor_notice(&message.role, &raw);
    message.notice = super::notice::message_notice(&message.role, &raw);
    message.coverage = coverage;
    message.detached_custom = detached_custom;
    message.visibility = visibility;
    message.reported_at = wire
        .timestamp
        .map(crate::domain::session::message::MessageTimestamp::from_millis);
    message.reported_duration = wire.duration_ms.and_then(|milliseconds| {
        use crate::domain::session::message::MessageDuration;
        let elapsed = std::time::Duration::from_millis(milliseconds);
        match message.role {
            MessageRole::ToolResult => Some(MessageDuration::ToolExecution(elapsed)),
            MessageRole::Assistant => Some(MessageDuration::Response(elapsed)),
            _ => None,
        }
    });
    message.tool_call_id = wire.tool_call_id;
    message.tool_name = wire.tool_name;
    message.is_error = wire.is_error;
    message.stop_reason = wire.stop_reason;
    message.error_message = wire.error_message;
    message.custom_type = wire.custom_type;
    message.details = wire.details.map(Into::into);
    if message.role == MessageRole::ToolResult && !message.is_error && !message.was_failed() {
        message.detached_tool = adapt_tool_result(&raw, message.tool_call_id.as_deref());
    }
    message.raw = raw.into();
    crate::tools::annotate(&mut message);
    // Generic Pi annotation defaults to success. A delivered notification is
    // not an executed operation, including one reporting a child's outcome.
    if message.supervisor_notice.is_some() || message.notice.is_some() {
        message.state = None;
    }
    message
}

/// Preserve Pi's positive split-usage preference and total fallback, without
/// letting malformed overlarge split counts panic or wrap in release builds.
pub(crate) fn context_tokens_from_usage(raw: &Value) -> Option<u64> {
    let usage = raw.get("usage")?;
    let part = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let prompt = part("input")
        .checked_add(part("cacheRead"))
        .and_then(|sum| sum.checked_add(part("cacheWrite")));
    match prompt {
        Some(prompt) if prompt > 0 => Some(prompt),
        _ => usage.get("totalTokens").and_then(Value::as_u64),
    }
}

/// A validated compact result becomes ordinary readable summary content. The
/// source result remains exact apart from the adapter-owned role wrapper.
pub fn normalize_compaction_result(mut raw: Value) -> Option<NormalizedMessage> {
    raw.get("summary").and_then(Value::as_str)?;
    raw.as_object_mut()?
        .insert("role".into(), Value::String("compactionSummary".into()));
    Some(normalize_message(raw))
}

fn normalize_block(raw: Value) -> ContentBlock {
    super::normalize_block(raw)
}

#[cfg(test)]
mod tests;
