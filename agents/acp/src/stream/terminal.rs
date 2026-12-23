//! Codex ACP's v1 terminal metadata extension, scoped to an already known tool.
//! Read/search commands may emit output without a Terminal content reference.
//! Terminal IDs are never process IDs or independent tool-outcome authority.
use std::collections::BTreeMap;

use agent_client_protocol::v1::schema::{TerminalId, ToolCall, ToolCallContent};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::StreamError;

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Terminals(BTreeMap<String, Buffer>);

#[derive(Clone, Default, Serialize, Deserialize)]
struct Buffer {
    output: String,
    exit: Option<Value>,
}

impl Terminals {
    pub(super) fn observe(&mut self, call: &ToolCall) -> Result<(), StreamError> {
        for content in &call.content {
            if let ToolCallContent::Terminal(terminal) = content {
                self.0.entry(terminal.terminal_id.to_string()).or_default();
            }
        }
        let Some(meta) = &call.meta else {
            return Ok(());
        };
        let delta = meta.get("terminal_output_delta");
        let output = meta.get("terminal_output");
        if delta.is_some() && output.is_some() {
            return Err(StreamError::InvalidContent);
        }
        for key in [
            "terminal_info",
            "terminal_output_delta",
            "terminal_output",
            "terminal_exit",
        ] {
            let Some(value) = meta.get(key) else {
                continue;
            };
            let id = value
                .get("terminal_id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or(StreamError::InvalidContent)?;
            // The enclosing tool call is already identity-checked. This optional
            // extension also carries read/search output without Terminal content;
            // its ID creates only a tool-local output buffer, never a new tool.
            let buffer = self.0.entry(id.to_owned()).or_default();
            match key {
                "terminal_output_delta" | "terminal_output" => {
                    let data = value
                        .get("data")
                        .and_then(Value::as_str)
                        .ok_or(StreamError::InvalidContent)?;
                    buffer.output.push_str(data);
                }
                "terminal_exit" => {
                    buffer.exit = Some(value.clone());
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub(super) fn output(&self, id: &TerminalId) -> Option<&str> {
        self.0
            .get(&id.to_string())
            .map(|buffer| buffer.output.as_str())
    }
    pub(super) fn outputs(&self) -> impl Iterator<Item = &str> {
        self.0
            .values()
            .map(|buffer| buffer.output.as_str())
            .filter(|output| !output.is_empty())
    }
    pub(super) fn bytes(&self) -> usize {
        self.0
            .iter()
            .map(|(id, buffer)| {
                id.len()
                    + buffer.output.len()
                    + buffer
                        .exit
                        .as_ref()
                        .map_or(0, |exit| exit.to_string().len())
            })
            .sum()
    }
}
