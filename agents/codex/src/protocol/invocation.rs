use std::collections::VecDeque;

use octarium_domain::session::event::SessionEvent;
use serde_json::{Value, json};

use super::{Projection, token};

impl Projection {
    /// This experimental notification carries the model-facing call identity.
    /// Public ThreadItem::FunctionCallOutput does not have that association.
    pub(super) fn invocation_return(
        &mut self,
        params: &Value,
    ) -> Result<Vec<SessionEvent>, String> {
        let receipt = &params["item"];
        // Raw events also include instructions, reasoning and user messages.
        // They must not become duplicate transcript entries or raw UI records.
        if receipt["type"] != "function_call_output" {
            return Ok(vec![]);
        }
        if params["threadId"].as_str() != Some(&self.thread) {
            return Err("missing invocation receipt thread identity".into());
        }
        let Some(call) = token(&receipt["call_id"]) else {
            return Ok(vec![]);
        };
        let turn = token(&params["turnId"]).ok_or("missing invocation receipt turn identity")?;
        let key = (turn.to_owned(), call.to_owned());
        let Some(item) = self
            .items
            .get(&key)
            .filter(|item| item["type"] == "commandExecution")
        else {
            return Ok(vec![]);
        };
        if self.returned_commands.contains(&key) {
            return Ok(vec![]);
        }
        let result = match &receipt["output"] {
            Value::String(text) => json!({"content":[{"type":"text","text":text}]}),
            Value::Array(content) => json!({"content":content}),
            _ => return Err("invalid command invocation output receipt".into()),
        };
        let (tool_name, _, _, _) =
            crate::tools::facts(item).ok_or("invocation receipt without command facts")?;
        let tool_call_id = crate::tools::key(&self.thread, turn, call);
        let mut presentation = crate::tools::presentation(item);
        presentation.state = Some(octarium_domain::ActivityState::Succeeded);
        if let Some(terminal) = self.terminals.get(&key) {
            Self::enrich_terminal(&mut presentation, terminal);
        }
        self.returned_commands.insert(key);
        self.pending_tool_progress
            .retain(|(owner, _), _| owner != turn);
        self.pending_tool_progress_count =
            self.pending_tool_progress.values().map(VecDeque::len).sum();
        self.recompute_active_bytes()?;
        // Finish the observed invocation clock, but retain the process owner,
        // output buffer and native history admission for the eventual exit.
        // Neither output prose nor turn completion determines an exit status.
        Ok(vec![
            SessionEvent::ToolProcessExitPending {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                pending: true,
            },
            SessionEvent::ToolPresentationUpdated {
                tool_call_id: tool_call_id.clone(),
                tool_name: tool_name.clone(),
                presentation,
            },
            SessionEvent::ToolEnd {
                tool_call_id,
                tool_name,
                state: octarium_domain::ActivityState::Succeeded,
                result,
                is_error: false,
                execution_duration: None,
                projection: None,
            },
        ])
    }
}
