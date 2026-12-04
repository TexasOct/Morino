//! Adapter-owned retained-entry codec. Source JSON stays on the message; the
//! metadata envelope preserves normalized ACP facts for detached history reads.
use octarium_agent_protocol::AgentCatalogError;
use octarium_domain::session::{
    activity::ActivityState,
    history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
    message::{ContentBlock, MessageRole, NormalizedMessage},
    tool::{ToolCategory, ToolPresentation},
};
use serde_json::{Value, json};

/// Bound the retained normalized entry, not only the original wire record.
/// Includes blocks, source evidence and the detached-history metadata envelope.
pub(crate) fn entry_bytes(entry: &SessionEntry) -> usize {
    struct Count(usize);
    impl std::fmt::Write for Count {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0 = self.0.saturating_add(text.len());
            if self.0 > crate::connection::EVENT_BYTES {
                Err(std::fmt::Error)
            } else {
                Ok(())
            }
        }
    }
    let mut count = Count(0);
    if std::fmt::write(&mut count, format_args!("{entry:?}")).is_err() {
        crate::connection::EVENT_BYTES + 1
    } else {
        count.0
    }
}

fn state(value: Option<ActivityState>) -> Value {
    value
        .map(|state| {
            json!(match state {
                ActivityState::Queued => "queued",
                ActivityState::Running => "running",
                ActivityState::WaitingForInput => "waiting",
                ActivityState::Interrupted => "interrupted",
                ActivityState::Succeeded => "succeeded",
                ActivityState::Failed => "failed",
                ActivityState::Cancelled => "cancelled",
            })
        })
        .unwrap_or(Value::Null)
}
fn read_state(value: &Value) -> Result<Option<ActivityState>, AgentCatalogError> {
    Ok(match value.as_str() {
        None if value.is_null() => None,
        Some("queued") => Some(ActivityState::Queued),
        Some("running") => Some(ActivityState::Running),
        Some("waiting") => Some(ActivityState::WaitingForInput),
        Some("interrupted") => Some(ActivityState::Interrupted),
        Some("succeeded") => Some(ActivityState::Succeeded),
        Some("failed") => Some(ActivityState::Failed),
        Some("cancelled") => Some(ActivityState::Cancelled),
        _ => return Err(corrupt()),
    })
}
fn category(value: ToolCategory) -> &'static str {
    match value {
        ToolCategory::Read => "read",
        ToolCategory::Write => "write",
        ToolCategory::Edit => "edit",
        ToolCategory::Search => "search",
        ToolCategory::Execute => "execute",
        ToolCategory::Network => "network",
        ToolCategory::Delegate => "delegate",
        ToolCategory::Plan => "plan",
        ToolCategory::Review => "review",
        ToolCategory::Generic => "generic",
    }
}
fn presentation(value: &ToolPresentation) -> Value {
    json!({"category":category(value.category), "target":value.target,
        "preview":value.preview, "state":state(value.state)})
}
fn read_presentation(value: &Value) -> Result<ToolPresentation, AgentCatalogError> {
    let mut result = ToolPresentation::default();
    result.category = match value["category"].as_str() {
        Some("read") => ToolCategory::Read,
        Some("write") => ToolCategory::Write,
        Some("edit") => ToolCategory::Edit,
        Some("search") => ToolCategory::Search,
        Some("execute") => ToolCategory::Execute,
        Some("network") => ToolCategory::Network,
        Some("delegate") => ToolCategory::Delegate,
        Some("plan") => ToolCategory::Plan,
        Some("review") => ToolCategory::Review,
        Some("generic") => ToolCategory::Generic,
        _ => return Err(corrupt()),
    };
    result.target = optional_string(&value["target"])?;
    result.preview = string(&value["preview"])?;
    result.state = read_state(&value["state"])?;
    Ok(result)
}
pub(crate) fn encode(message: &NormalizedMessage) -> Value {
    let blocks: Vec<_> = message
        .blocks
        .iter()
        .map(|block| match block {
            ContentBlock::Text(text) => json!({"text":text}),
            ContentBlock::Thinking(text) => json!({"thinking":text}),
            ContentBlock::Image { mime_type, data } => {
                json!({"image":{"mime":mime_type,"data":data}})
            }
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
                argument_buffer,
            } => {
                json!({"tool":{"id":id,"name":name,"arguments":arguments,"buffer":argument_buffer}})
            }
            ContentBlock::Unknown(value) => json!({"unknown":value}),
        })
        .collect();
    let presentations: serde_json::Map<_, _> = message
        .tool_presentations
        .iter()
        .map(|(id, value)| (id.clone(), presentation(value)))
        .collect();
    json!({"octariumAcpEntry":1,"role":match message.role {
        MessageRole::User => "user", MessageRole::Assistant => "assistant",
        MessageRole::ToolResult => "tool_result", _ => "unsupported",
    },"blocks":blocks,"source":message.raw,"producer":message.producer_message_id,
        "state":state(message.state),"stop":message.stop_reason,
        "error":message.error_message,"isError":message.is_error,
        "toolId":message.tool_call_id,"toolName":message.tool_name,
        "presentations":presentations,"resultPresentation":message.result_presentation.as_ref().map(presentation)})
}
fn corrupt() -> AgentCatalogError {
    AgentCatalogError::Corrupt {
        detail: "Invalid retained ACP history entry".into(),
    }
}
fn string(value: &Value) -> Result<String, AgentCatalogError> {
    value.as_str().map(str::to_owned).ok_or_else(corrupt)
}
fn optional_string(value: &Value) -> Result<Option<String>, AgentCatalogError> {
    if value.is_null() {
        Ok(None)
    } else {
        string(value).map(Some)
    }
}
pub(crate) fn retained(
    entries: &[EntryMeta],
    leaf: Option<String>,
) -> Result<HistoryBatch, AgentCatalogError> {
    let entries = entries
        .iter()
        .map(|meta| {
            let value = meta.raw.value();
            if value["octariumAcpEntry"] != 1 {
                return Err(corrupt());
            }
            let role = match value["role"].as_str() {
                Some("user") => MessageRole::User,
                Some("assistant") => MessageRole::Assistant,
                Some("tool_result") => MessageRole::ToolResult,
                _ => return Err(corrupt()),
            };
            let blocks = value["blocks"]
                .as_array()
                .ok_or_else(corrupt)?
                .iter()
                .map(|block| {
                    Ok(if let Some(text) = block.get("text") {
                        ContentBlock::Text(string(text)?)
                    } else if let Some(text) = block.get("thinking") {
                        ContentBlock::Thinking(string(text)?)
                    } else if let Some(image) = block.get("image") {
                        ContentBlock::Image {
                            mime_type: optional_string(&image["mime"])?,
                            data: optional_string(&image["data"])?,
                        }
                    } else if let Some(tool) = block.get("tool") {
                        ContentBlock::ToolCall {
                            id: string(&tool["id"])?,
                            name: string(&tool["name"])?,
                            arguments: tool["arguments"].clone().into(),
                            argument_buffer: string(&tool["buffer"])?,
                        }
                    } else if let Some(value) = block.get("unknown") {
                        ContentBlock::Unknown(value.clone().into())
                    } else {
                        return Err(corrupt());
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut message = NormalizedMessage::new(role, blocks, value["source"].clone());
            message.source_entry_id = meta.id.clone();
            message.producer_message_id = optional_string(&value["producer"])?;
            message.state = read_state(&value["state"])?;
            message.stop_reason = optional_string(&value["stop"])?;
            message.error_message = optional_string(&value["error"])?;
            message.is_error = value["isError"].as_bool().ok_or_else(corrupt)?;
            message.tool_call_id = optional_string(&value["toolId"])?;
            message.tool_name = optional_string(&value["toolName"])?;
            for (id, value) in value["presentations"].as_object().ok_or_else(corrupt)? {
                message
                    .tool_presentations
                    .insert(id.clone(), read_presentation(value)?);
            }
            if !value["resultPresentation"].is_null() {
                message.result_presentation =
                    Some(read_presentation(&value["resultPresentation"])?);
            }
            Ok(SessionEntry {
                meta: meta.clone(),
                kind: SessionEntryKind::Message(message),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(HistoryBatch {
        entries,
        leaf_id: leaf,
        usage: None,
        hooks: Vec::new(),
        hook_retention: None,
    })
}
