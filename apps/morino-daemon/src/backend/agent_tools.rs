//! Daemon-hosted loopback Streamable HTTP MCP server exposing built-in
//! workspace and agent/session orchestration tools to session agents.
use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use anyhow::Result;
use morino_agent_protocol::BuiltinMcpServer;
use morino_api::WorkspaceKey;
use morino_domain::SessionId;
use serde_json::Value;
use tokio::sync::watch;

use self::tokens::{SessionToolGrant, TokenRegistry};
use super::state::DaemonState;

mod schema;
mod server;
mod session_tools;
#[cfg(test)]
mod tests;
mod tokens;
mod workspace_tools;

const TOOL_TIMEOUT: Duration = Duration::from_secs(30);

/// Error returned by a single MCP tool execution (`isError: true`).
#[derive(Clone, Debug)]
pub(crate) struct ToolError {
    pub message: String,
}

impl ToolError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl From<morino_wire::error::WireBackendError> for ToolError {
    fn from(error: morino_wire::error::WireBackendError) -> Self {
        Self::new(error.detail)
    }
}

impl From<morino_api::BackendError> for ToolError {
    fn from(error: morino_api::BackendError) -> Self {
        Self::new(error.detail)
    }
}

/// Process-lifetime service owning the loopback MCP listener and token registry.
pub(crate) struct AgentToolService {
    url: String,
    tokens: Arc<TokenRegistry>,
    state: Arc<OnceLock<Arc<DaemonState>>>,
    stop: watch::Sender<bool>,
}

impl AgentToolService {
    pub(crate) fn start(runtime: tokio::runtime::Handle) -> Result<Self> {
        let tokens = Arc::new(TokenRegistry::default());
        let state = Arc::new(OnceLock::new());
        let (stop, stop_rx) = watch::channel(false);
        let url = server::spawn(runtime, Arc::clone(&tokens), Arc::clone(&state), stop_rx)?;
        Ok(Self {
            url,
            tokens,
            state,
            stop,
        })
    }

    pub(crate) fn attach_state(&self, state: Arc<DaemonState>) {
        let _ = self.state.set(state);
    }

    pub(crate) fn mcp_servers_for_session(
        &self,
        workspace: &WorkspaceKey,
        session: &SessionId,
    ) -> Vec<BuiltinMcpServer> {
        let bearer_token = self.tokens.issue_or_get(workspace, session);
        vec![BuiltinMcpServer {
            name: "morino".to_owned(),
            url: self.url.clone(),
            bearer_token,
        }]
    }

    #[cfg(test)]
    pub(crate) fn url(&self) -> &str {
        &self.url
    }

    #[cfg(test)]
    pub(crate) fn tokens(&self) -> &Arc<TokenRegistry> {
        &self.tokens
    }

    pub(crate) fn shutdown(&self) {
        self.stop.send_replace(true);
    }
}

impl Drop for AgentToolService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub(crate) fn dispatch_tool(
    state: &DaemonState,
    tokens: &TokenRegistry,
    grant: &SessionToolGrant,
    name: &str,
    arguments: &Value,
) -> Result<Value, ToolError> {
    if !arguments.is_object() {
        return Err(ToolError::new("tool arguments must be a JSON object"));
    }
    match name {
        "morino_list_projects" => workspace_tools::list_projects(state, grant, arguments),
        "morino_list_workspaces" => workspace_tools::list_workspaces(state, grant, arguments),
        "morino_list_branches" => workspace_tools::list_branches(state, grant, arguments),
        "morino_create_workspace" => workspace_tools::create_workspace(state, grant, arguments),
        "morino_rename_workspace" => workspace_tools::rename_workspace(state, grant, arguments),
        "morino_archive_workspace" => workspace_tools::archive_workspace(state, grant, arguments),
        "morino_list_agents" => session_tools::list_agents(state, grant),
        "morino_create_session" => session_tools::create_session(state, tokens, grant, arguments),
        "morino_list_sessions" => session_tools::list_sessions(state, grant, arguments),
        "morino_read_session" => session_tools::read_session(state, grant, arguments),
        "morino_send_prompt" => session_tools::send_prompt(state, grant, arguments),
        _ => Err(ToolError::new(format!("unknown tool: {name}"))),
    }
}

pub(crate) fn optional_string(arguments: &Value, key: &str) -> Result<Option<String>, ToolError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
        }
        Some(_) => Err(ToolError::new(format!("argument '{key}' must be a string"))),
    }
}

pub(crate) fn require_string(arguments: &Value, key: &str) -> Result<String, ToolError> {
    optional_string(arguments, key)?
        .ok_or_else(|| ToolError::new(format!("argument '{key}' is required and cannot be empty")))
}

pub(crate) fn optional_bool(arguments: &Value, key: &str) -> Result<Option<bool>, ToolError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(ToolError::new(format!(
            "argument '{key}' must be a boolean"
        ))),
    }
}

pub(crate) fn optional_u64(arguments: &Value, key: &str) -> Result<Option<u64>, ToolError> {
    match arguments.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(value)) => value
            .as_u64()
            .ok_or_else(|| {
                ToolError::new(format!("argument '{key}' must be a non-negative integer"))
            })
            .map(Some),
        Some(_) => Err(ToolError::new(format!(
            "argument '{key}' must be a non-negative integer"
        ))),
    }
}
