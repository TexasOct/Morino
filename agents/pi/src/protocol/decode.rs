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
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn title_eligibility_excludes_native_summary_fallback_and_preserves_original_source() {
        use octarium_domain::session::catalog::first_user_text;
        for content in [
            None,
            Some(Value::Null),
            Some(json!(42)),
            Some(json!({})),
            Some(json!(true)),
        ] {
            let mut raw = json!({"role":"user","summary":"fallback summary"});
            if let Some(content) = content {
                raw["content"] = content;
            }
            let message = normalize_message(raw.clone());
            assert_eq!(message.raw, raw);
            assert_eq!(message.plain_text(), "fallback summary");
            assert!(!message.title_eligible);
            assert_eq!(first_user_text(&message), None);
        }
        for content in [
            json!(" user text "),
            json!([{"type":"text","text":" user text "}]),
        ] {
            let raw = json!({"role":"user","content":content,"summary":"not the title"});
            let message = normalize_message(raw.clone());
            assert!(message.title_eligible);
            assert_eq!(first_user_text(&message).as_deref(), Some(" user text "));
            assert_eq!(message.raw, raw);
        }
    }

    #[test]
    fn context_usage_prefers_positive_prompt_split_and_keeps_tolerant_total_fallback() {
        for (usage, expected) in [
            (
                json!({"input":256,"cacheRead":46976,"cacheWrite":0,"totalTokens":47598}),
                Some(47232),
            ),
            (json!({"totalTokens":900}), Some(900)),
            (json!({"input":0,"cacheRead":0,"totalTokens":7}), Some(7)),
            (
                json!({"input":-1,"cacheRead":"20","cacheWrite":0.5,"totalTokens":9}),
                Some(9),
            ),
            (json!({"input":-1,"cacheRead":"20","cacheWrite":0.5}), None),
            (
                json!({"input":u64::MAX,"cacheRead":1,"totalTokens":15}),
                Some(15),
            ),
            (json!({"input":u64::MAX,"cacheRead":1}), None),
            (json!({"input":u64::MAX}), Some(u64::MAX)),
            (json!({"totalTokens":0}), Some(0)),
            (json!(null), None),
        ] {
            let raw = json!({"role":"assistant","content":"reply","usage":usage});
            let message = normalize_message(raw.clone());
            assert_eq!(message.context_tokens, expected, "{usage}");
            assert_eq!(message.raw, raw);
        }
        assert_eq!(
            normalize_message(json!({"role":"user"})).context_tokens,
            None
        );
    }

    #[test]
    fn retry_facts_are_decoded_at_pi_boundary_with_exact_unsigned_semantics() {
        use octarium_domain::session::event::{RetryInfo, SessionEvent};
        for kind in [
            "auto_retry_start",
            "summarization_retry_scheduled",
            "summarization_retry_attempt_start",
        ] {
            for (value, expected) in [
                (Some(json!(0)), Some(0)),
                (Some(json!(u64::MAX)), Some(u64::MAX)),
                (None, None),
                (Some(Value::Null), None),
                (Some(json!(-1)), None),
                (Some(json!(1.5)), None),
                (Some(json!("2")), None),
                (Some(json!(true)), None),
            ] {
                let mut raw = json!({"type":kind,"private":"retained evidence"});
                if let Some(value) = value {
                    for key in ["attempt", "maxAttempts", "delayMs"] {
                        raw[key] = value.clone();
                    }
                }
                let DecodedRecord::Event(event) = decode_record(raw.clone()) else {
                    panic!("retry event");
                };
                let SessionEvent::RetryStart {
                    retry,
                    raw: original,
                } = SessionEvent::from(*event)
                else {
                    panic!("normalized retry");
                };
                assert_eq!(
                    retry,
                    RetryInfo {
                        attempt: expected,
                        max_attempts: expected,
                        delay_ms: expected
                    }
                );
                assert_eq!(original, raw);
            }
        }
    }

    #[test]
    fn fallback_event_facts_are_adapted_without_discarding_native_evidence() {
        use octarium_domain::session::event::SessionEvent;
        for (raw, expected) in [
            (
                json!({"type":"future_kind","keep":[1]}),
                Some("future_kind"),
            ),
            (json!({"type":"","keep":[1]}), Some("")),
            (json!({"type":42,"keep":[1]}), None),
            (json!(["opaque"]), None),
        ] {
            let event = crate::protocol::unknown_session_event(raw.clone());
            assert!(
                matches!(event, SessionEvent::Unknown { event_type, raw: original }
                if event_type.as_deref() == expected && original == raw)
            );
        }
        for (id, expected) in [
            (Some(json!("original")), "original"),
            (Some(json!("")), ""),
            (Some(json!(42)), "direct-bash"),
            (None, "direct-bash"),
        ] {
            let mut raw = json!({"type":"bash_execution_update","preserve":true});
            if let Some(id) = id {
                raw["id"] = id;
            }
            let event = SessionEvent::from(PiEvent::BashUpdate { raw: raw.clone() });
            assert!(
                matches!(event, SessionEvent::BashUpdate { activity_id, raw: original }
                if activity_id == expected && original == raw)
            );
        }
        let raw = json!({"type":"extension_error","extra":"preserved"});
        let event = SessionEvent::from(PiEvent::ExtensionError {
            message: "failed".into(),
            raw: raw.clone(),
        });
        assert!(
            matches!(event, SessionEvent::ExtensionError { event_type: Some(kind), raw: original, .. }
            if kind == "extension_error" && original == raw)
        );
    }

    #[test]
    fn standard_session_info_event_distinguishes_clears_and_malformed_values() {
        for raw in [
            json!({"type":"session_info_changed"}),
            json!({"type":"session_info_changed","name":null}),
            json!({"type":"session_info_changed","name":""}),
        ] {
            assert!(
                matches!(decode_record(raw), DecodedRecord::Event(event) if matches!(*event, PiEvent::SessionInfoChanged { .. }))
            );
        }
        for name in [json!(12), json!({}), json!([]), json!(true)] {
            let raw = json!({"type":"session_info_changed","name":name});
            assert!(
                matches!(decode_record(raw.clone()), DecodedRecord::Event(event) if matches!(*event, PiEvent::Unknown(ref value) if value == &raw))
            );
        }
    }

    #[test]
    fn message_timestamp_is_decoded_as_reported_creation_instant() {
        use octarium_domain::session::message::MessageTimestamp;
        for (value, expected) in [
            (Some(json!(0)), Some(0)),
            (Some(json!(1_794_644_039_383u64)), Some(1_794_644_039_383)),
            (Some(json!(u64::MAX)), Some(u64::MAX)),
            (None, None),
            (Some(Value::Null), None),
            (Some(json!(-1)), None),
            (Some(json!(1.5)), None),
            (Some(json!("2")), None),
            (Some(json!(true)), None),
        ] {
            let mut raw = json!({"role":"user","content":"hello"});
            if let Some(value) = value {
                raw["timestamp"] = value;
            }
            let message = normalize_message(raw.clone());
            assert_eq!(
                message.reported_at.map(MessageTimestamp::as_millis),
                expected
            );
            assert_eq!(message.raw, raw);
        }
    }
}
