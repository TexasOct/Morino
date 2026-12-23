//! Child evidence uses the same message and execution adapters as the parent.
//! Consumers receive typed facts; raw envelopes remain Copy/source evidence.
use std::path::Path;

use octarium_domain::{
    SessionId,
    session::{
        event::SessionEvent,
        message::{ContentBlock, MessageDuration, NormalizedMessage},
        subagents::{
            ChildHistorySource, ChildMessageEvidence, ChildSessionHistory, InspectionMessage,
            InspectionMessageKind,
            observation::{
                ObservationInspectReply, ObservationStreamMessage, ObservationStreamPhase,
            },
        },
    },
};

use crate::protocol::DecodedRecord;
fn normalize_evidence(message: &InspectionMessage) -> NormalizedMessage {
    if let Some(raw) = &message.raw_message {
        return crate::protocol::normalize_message(raw.clone());
    }
    if let Some(event) = &message.tool_event {
        let field = if event["type"] == "tool_execution_update" {
            "partialResult"
        } else {
            "result"
        };
        let mut raw = event[field].as_object().cloned().unwrap_or_default();
        raw.insert("role".into(), serde_json::json!("toolResult"));
        // Event duration is authoritative; never inherit a nested result duration.
        raw.remove("durationMs");
        if let Some(duration) = event.get("durationMs") {
            raw.insert("durationMs".into(), duration.clone());
        }
        raw.insert("toolCallId".into(), event["toolCallId"].clone());
        raw.insert("toolName".into(), event["toolName"].clone());
        if let Some(error) = event.get("isError") {
            raw.insert("isError".into(), error.clone());
        }
        return crate::protocol::normalize_message(serde_json::Value::Object(raw));
    }
    let content = message.content.clone().unwrap_or_else(|| {
        if message.kind == InspectionMessageKind::ToolCall {
            vec![serde_json::json!({"type":"toolCall","id":message.tool_call_id.as_deref().unwrap_or(""),"name":message.name,"arguments":serde_json::from_str::<serde_json::Value>(&message.text).unwrap_or_else(|_|serde_json::Value::String(message.text.clone()))})]
        } else { vec![serde_json::json!({"type":"text","text":message.text})] }
    });
    // Legacy bounded evidence has no original envelope. Preserve block metadata,
    // but don't invent a Source section for adapter-synthesized routing fields.
    let mut normalized = crate::protocol::normalize_message(serde_json::json!({
        "role":if message.role == "tool" { "toolResult" } else { &message.role },
        "content":content,
    }));
    normalized.tool_call_id.clone_from(&message.tool_call_id);
    normalized.tool_name.clone_from(&message.name);
    normalized.is_error = message.is_error.unwrap_or(false);
    normalized.raw.value_mut()["toolCallId"] = serde_json::json!(message.tool_call_id);
    normalized.raw.value_mut()["toolName"] = serde_json::json!(message.name);
    normalized.raw.value_mut()["isError"] = serde_json::json!(message.is_error.unwrap_or(false));
    crate::tools::annotate(&mut normalized);
    normalized
}

pub fn normalize_child_message(message: &mut InspectionMessage) {
    let normalized = normalize_evidence(message);
    let mut execution = Vec::new();
    let mut append_message = true;
    if let Some(raw) = &message.tool_event
        && let DecodedRecord::Event(event) = crate::protocol::decode_record(raw.clone())
    {
        let event = SessionEvent::from(*event);
        if matches!(
            event,
            SessionEvent::ToolStart { .. }
                | SessionEvent::ToolUpdate { .. }
                | SessionEvent::ToolEnd { .. }
        ) {
            append_message = matches!(event, SessionEvent::ToolEnd { .. });
            execution.push(event);
        }
    }
    if execution.is_empty() {
        for block in &normalized.blocks {
            if let ContentBlock::ToolCall {
                id,
                name,
                arguments,
                ..
            } = block
                && !id.is_empty()
            {
                execution.push(SessionEvent::ToolStart {
                    tool_call_id: id.clone(),
                    tool_name: name.clone(),
                    args: arguments.value().into_owned(),
                });
            }
        }
        if message.kind == InspectionMessageKind::ToolResult
            && let Some(id) = message.tool_call_id.as_ref().filter(|id| !id.is_empty())
        {
            let name = message.name.clone().unwrap_or_default();
            if message.phase == Some(ObservationStreamPhase::Streaming) {
                execution.push(SessionEvent::ToolUpdate {
                    tool_call_id: id.clone(),
                    tool_name: name,
                    partial_result: if message.raw_message.is_some() {
                        normalized.raw.value().into_owned()
                    } else {
                        serde_json::json!({"content": normalized.raw.value()["content"]})
                    },
                });
                append_message = false;
            } else if let Some(state) = normalized.state {
                execution.push(SessionEvent::ToolEnd {
                    state,
                    tool_call_id: id.clone(),
                    tool_name: name,
                    result: normalized.raw.value().into_owned(),
                    is_error: normalized.is_error,
                    execution_duration: match normalized.reported_duration {
                        Some(MessageDuration::ToolExecution(elapsed)) => Some(elapsed),
                        _ => None,
                    },
                    projection: None,
                });
            }
        }
    }
    let execution = execution
        .into_iter()
        .flat_map(crate::tools::events)
        .collect();
    message.normalized = Some(Box::new(ChildMessageEvidence {
        message: normalized,
        execution,
        append_message,
    }));
}

/// Adjacent producer blocks are reassembled before normalization, with exact
/// message identity/offset correspondence. Display keys never authorize joins.
pub fn normalize_observation_reply(reply: &mut ObservationInspectReply) {
    for message in &mut reply.messages {
        normalize_child_message(message);
    }
    let Some(stream) = &mut reply.stream else {
        return;
    };
    normalize_stream_messages(&mut stream.messages);
}

pub fn normalize_stream_messages(messages: &mut Vec<ObservationStreamMessage>) {
    let mut grouped: Vec<ObservationStreamMessage> = Vec::new();
    for projection in std::mem::take(messages) {
        if let Some(previous) = grouped.last_mut()
            && projection.message_key.is_some()
            && previous.message_key == projection.message_key
            && previous.role == projection.role
            && previous.canonical_id == projection.canonical_id
            && previous.phase == projection.phase
            && previous.raw_message.is_some() == projection.raw_message.is_some()
            && previous
                .block_offset
                .zip(projection.block_offset)
                .is_some_and(|(start, next)| {
                    previous
                        .content
                        .as_ref()
                        .is_some_and(|content| start.saturating_add(content.len()) == next)
                })
            && let Some(content) = &projection.content
        {
            previous
                .content
                .as_mut()
                .expect("checked content")
                .extend(content.iter().cloned());
            match (&mut previous.raw_message, &projection.raw_message) {
                (Some(previous_raw), Some(raw)) => {
                    if let (Some(previous_content), Some(content)) = (
                        previous_raw["content"].as_array_mut(),
                        raw["content"].as_array(),
                    ) {
                        previous_content.extend(content.iter().cloned());
                    } else {
                        previous.raw_message = None;
                    }
                }
                _ => previous.raw_message = None,
            }
            continue;
        }
        grouped.push(projection);
    }
    for projection in &mut grouped {
        let mut evidence = InspectionMessage {
            normalized: None,
            raw_message: projection.raw_message.clone(),
            tool_event: projection.tool_event.clone(),
            role: projection.role.clone(),
            kind: projection.kind,
            text: projection.text.clone(),
            name: projection.name.clone(),
            is_error: Some(projection.is_error),
            tool_call_id: projection.tool_call_id.clone(),
            content: projection.content.clone(),
            phase: Some(projection.phase),
        };
        normalize_child_message(&mut evidence);
        projection.normalized = evidence.normalized;
    }
    *messages = grouped;
}

/// Decode the explicit producer locator once. Backend still owns containment,
/// file capture, lease/reader admission and identity validation of captured bytes.
pub(crate) fn locate_history(history: Option<&mut ChildSessionHistory>, source: &str) {
    let Some(history) = history else {
        return;
    };
    let Some(id) = history
        .session_id
        .as_deref()
        .filter(|id| !id.is_empty() && id.len() <= 256)
    else {
        return;
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(source) else {
        return;
    };
    let Some(path) = value
        .pointer("/history/sessionFile")
        .or_else(|| value.pointer("/history/session_file"))
        .or_else(|| value.get("sessionFile"))
        .and_then(serde_json::Value::as_str)
    else {
        return;
    };
    if path.len() <= 16384 && Path::new(path).is_absolute() {
        history.locator = Some(ChildHistorySource {
            path: path.into(),
            session: SessionId(id.into()),
        });
    }
}
