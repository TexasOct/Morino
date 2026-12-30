use agent_client_protocol::v1::schema::{self, ToolCallUpdate, ToolKind};
use morino_domain::session::{
    activity::ActivityState,
    event::SessionEvent,
    message::{ContentBlock, MessageRole, NormalizedMessage},
    tool::{ToolCategory, ToolPresentation},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{StreamError, StreamProjection, content, terminal::Terminals};
use crate::connection::EVENT_BYTES;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Tool {
    pub(super) call: schema::ToolCall,
    id: String,
    #[serde(default)]
    pub(super) turn_id: String,
    name: String,
    guardian_review: bool,
    call_key: String,
    result_key: String,
    pub ended: bool,
    pub imported: bool,
    pub bytes: usize,
    terminals: Terminals,
}

impl StreamProjection {
    pub(super) fn tool_call(
        &mut self,
        call: schema::ToolCall,
    ) -> Result<Vec<SessionEvent>, StreamError> {
        let source_id = call.tool_call_id.to_string();
        if source_id.trim().is_empty() {
            return Err(StreamError::InvalidContent);
        }
        let current_turn_id = self.turn.as_ref().map(|turn| turn.id.clone());
        let mut reused_across_turns = false;
        if let Some(previous) = self.tool(&source_id)? {
            if previous.ended
                && current_turn_id
                    .as_deref()
                    .is_some_and(|turn_id| !turn_id.is_empty() && previous.turn_id != turn_id)
            {
                reused_across_turns = true;
            } else {
                if previous.call == call {
                    return Ok(Vec::new());
                }
                return self.tool_snapshot(source_id, call, false);
            }
        }
        let turn = self.turn.as_ref().ok_or(StreamError::NoActivePrompt)?;
        let id = if self.replaying && !reused_across_turns {
            self.key(&["history", "tool", &source_id])
        } else {
            self.key(&[&turn.id, "tool", &source_id])
        };
        let call_key = self.key(&[&id, "call"]);
        let result_key = self.key(&[&id, "result"]);
        let guardian_review = is_guardian_review(&call);
        let name = call.name.clone().unwrap_or_else(|| {
            if guardian_review {
                return "GuardianReview".into();
            }
            match call.kind {
                ToolKind::Read => "read",
                ToolKind::Edit => "edit",
                ToolKind::Delete => "delete",
                ToolKind::Move => "move",
                ToolKind::Search => "search",
                ToolKind::Execute => "execute",
                ToolKind::Think => "think",
                ToolKind::Fetch => "fetch",
                ToolKind::SwitchMode => "switch_mode",
                _ => "acp_tool",
            }
            .into()
        });
        let bytes = serde_json::to_vec(&call)
            .map_err(|_| StreamError::InvalidContent)?
            .len();
        self.save_tool(
            &source_id,
            &Tool {
                call: call.clone(),
                id,
                turn_id: turn.id.clone(),
                name,
                guardian_review,
                call_key,
                result_key,
                ended: false,
                imported: self.replaying,
                bytes,
                terminals: Default::default(),
            },
        )?;
        self.tool_snapshot(source_id, call, true)
    }

    pub(super) fn tool_update(
        &mut self,
        update: &ToolCallUpdate,
    ) -> Result<Vec<SessionEvent>, StreamError> {
        let id = update.tool_call_id.to_string();
        let previous = self.tool(&id)?.ok_or(StreamError::OrphanTool)?;
        let mut call = previous.call.clone();
        call.update(update.fields.clone());
        if call == previous.call && update.meta.is_none() {
            return Ok(Vec::new());
        }
        call.meta = update.meta.clone();
        let output_chunk = update.meta.as_ref().is_some_and(|meta| {
            meta.contains_key("terminal_output_delta") || meta.contains_key("terminal_output")
        });
        if call == previous.call && !output_chunk {
            return Ok(Vec::new());
        }
        self.tool_snapshot(id, call, false)
    }

    pub(super) fn tool_snapshot(
        &mut self,
        source_id: String,
        call: schema::ToolCall,
        initial: bool,
    ) -> Result<Vec<SessionEvent>, StreamError> {
        let mut tool = self.tool(&source_id)?.ok_or(StreamError::OrphanTool)?;
        if tool.ended && !self.replaying {
            if call.status == tool.call.status {
                return Err(StreamError::LateEndedToolUpdate);
            }
            return Err(StreamError::ConflictingTool);
        }
        let id = tool.id.clone();
        let name = tool.name.clone();
        let guardian_review = tool.guardian_review;
        let call_key = tool.call_key.clone();
        let result_key = tool.result_key.clone();
        let mut terminals = tool.terminals.clone();
        terminals.observe(&call)?;
        let state = crate::tool_state(call.status);
        let ended = matches!(
            call.status,
            schema::ToolCallStatus::Completed | schema::ToolCallStatus::Failed
        );
        let mut blocks = Vec::new();
        for value in &call.content {
            if let schema::ToolCallContent::Terminal(terminal) = value
                && let Some(output) = terminals.output(&terminal.terminal_id)
            {
                if !output.is_empty() {
                    blocks.push(ContentBlock::Text(output.into()));
                }
                continue;
            }
            blocks.push(match value {
                schema::ToolCallContent::Content(value) => content::block(&value.content)?,
                _ => ContentBlock::Unknown(
                    serde_json::to_value(value)
                        .map_err(|_| StreamError::InvalidContent)?
                        .into(),
                ),
            });
        }
        if !call
            .content
            .iter()
            .any(|content| matches!(content, schema::ToolCallContent::Terminal(_)))
        {
            blocks.extend(
                terminals
                    .outputs()
                    .map(|output| ContentBlock::Text(output.into())),
            );
        }
        if blocks.is_empty()
            && let Some(output) = &call.raw_output
        {
            blocks.push(match output {
                Value::String(text) => ContentBlock::Text(text.clone()),
                value => ContentBlock::Unknown(value.clone().into()),
            });
        }
        let mut events = Vec::new();
        if initial {
            events.push(SessionEvent::ToolStart {
                tool_call_id: id.clone(),
                tool_name: name.clone(),
                args: call.raw_input.clone().unwrap_or(Value::Null),
            });
        } else if !ended {
            events.push(SessionEvent::ToolStateUpdated {
                tool_call_id: id.clone(),
                tool_name: name.clone(),
                state,
            });
        }
        let mut presentation = ToolPresentation::default();
        presentation.category = if guardian_review {
            ToolCategory::Review
        } else {
            match call.kind {
                ToolKind::Read => ToolCategory::Read,
                ToolKind::Edit => ToolCategory::Edit,
                ToolKind::Delete | ToolKind::Move => ToolCategory::Write,
                ToolKind::Search => ToolCategory::Search,
                ToolKind::Execute => ToolCategory::Execute,
                ToolKind::Fetch => ToolCategory::Network,
                _ => ToolCategory::Generic,
            }
        };
        presentation.preview = if guardian_review && call.title == "Guardian Review" {
            String::new()
        } else {
            call.title.clone()
        };
        presentation.target = call
            .locations
            .first()
            .map(|location| location.path.to_string_lossy().into_owned());
        presentation.state = Some(state);
        events.push(SessionEvent::ToolPresentationUpdated {
            tool_call_id: id.clone(),
            tool_name: name.clone(),
            presentation: presentation.clone(),
        });
        events.push(SessionEvent::ToolOutputUpdated {
            tool_call_id: id.clone(),
            tool_name: name.clone(),
            blocks: blocks.clone(),
            final_output: ended,
        });
        if initial && !ended {
            events.push(SessionEvent::ToolStateUpdated {
                tool_call_id: id.clone(),
                tool_name: name.clone(),
                state,
            });
        }
        if ended {
            events.push(SessionEvent::ToolEnd {
                state,
                tool_call_id: id.clone(),
                tool_name: name.clone(),
                result: call
                    .raw_output
                    .clone()
                    .unwrap_or_else(|| json!({"content":call.content})),
                is_error: state == ActivityState::Failed,
                execution_duration: None,
                projection: None,
            });
        }
        if ended || self.replaying {
            let mut message = NormalizedMessage::new(
                MessageRole::Assistant,
                vec![ContentBlock::ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    arguments: call.raw_input.clone().unwrap_or(Value::Null).into(),
                    argument_buffer: String::new(),
                }],
                compact_tool_metadata(&call),
            );
            message.producer_message_id = Some(call_key.clone());
            message.state = if self.replaying {
                None
            } else {
                Some(ActivityState::Succeeded)
            };
            message
                .tool_presentations
                .insert(id.clone(), presentation.clone());
            events.push(self.entry(call_key, message));
            let mut message = NormalizedMessage::new(
                MessageRole::ToolResult,
                blocks,
                compact_tool_result_raw(&call),
            );
            message.producer_message_id = Some(result_key.clone());
            message.state = Some(state);
            message.tool_call_id = Some(id);
            message.tool_name = Some(name);
            message.is_error = state == ActivityState::Failed;
            message.result_presentation = Some(presentation);
            events.push(self.entry(result_key, message));
        }
        tool.bytes = terminals.bytes()
            + serde_json::to_vec(&call)
                .map_err(|_| StreamError::InvalidContent)?
                .len();
        if tool.bytes > EVENT_BYTES {
            return Err(StreamError::Capacity);
        }
        tool.call = call;
        tool.terminals = terminals;
        tool.ended = ended;
        self.save_tool(&source_id, &tool)?;
        Ok(events)
    }
}

fn compact_tool_metadata(call: &schema::ToolCall) -> Value {
    json!({
        "protocol": "acp",
        "toolCallId": call.tool_call_id,
        "kind": call.kind,
        "title": call.title,
        "status": call.status,
        "locations": call.locations,
    })
}

fn compact_tool_result_raw(call: &schema::ToolCall) -> Value {
    let mut value = compact_tool_metadata(call);
    if let Some(output) = &call.raw_output
        && serde_json::to_vec(output).is_ok_and(|bytes| bytes.len() <= 4096)
        && let Some(object) = value.as_object_mut()
    {
        object.insert("rawOutput".into(), output.clone());
    }
    value
}

/// Codex ACP's synthetic review identity, not a title or approval heuristic.
/// AIR only includes `action` in raw input; standard payloads additionally carry
/// the review identity. Keep the admitted classification through partial updates.
fn is_guardian_review(call: &schema::ToolCall) -> bool {
    if call.name.is_some() || call.kind != ToolKind::Think {
        return false;
    }
    let source_id = call.tool_call_id.to_string();
    let Some(review_id) = source_id.strip_prefix("guardian_assessment:") else {
        return false;
    };
    !review_id.trim().is_empty()
        && [call.raw_input.as_ref(), call.raw_output.as_ref()]
            .into_iter()
            .flatten()
            .all(|payload| match payload.get("reviewId") {
                Some(Value::String(id)) => id == review_id,
                Some(_) => false,
                None => true,
            })
}
