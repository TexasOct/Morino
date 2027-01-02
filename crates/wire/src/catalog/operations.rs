//! Operation names, closed query/command catalogs, and wire request envelopes.

use serde::{Deserialize, Serialize};

use super::{WireCommand, WireQuery};
use crate::{WIRE_SCHEMA_VERSION, error::WireBackendError, ids::WireWorkspaceKey};

/// Operation names a client sends. Names stay in one place so both halves of
/// the socket agree without the protocol crate knowing the business catalog.
pub const OPERATION_QUERY: &str = "backend.query";
pub const OPERATION_COMMAND: &str = "backend.command";
pub const OPERATION_WORKSPACE_ACQUIRE: &str = "workspace.acquire";
/// Acquire and release are fenced against stale jobs after origin teardown.
pub const FEATURE_SHARED_WORKSPACE_OBSERVATION: &str = "workspace.observation.shared.v1";
pub const OPERATION_WORKSPACE_POLL: &str = "workspace.poll";
pub const OPERATION_WORKSPACE_RETIRE: &str = "workspace.retire";
/// Drop one observation lease without stopping daemon-owned execution.
pub const OPERATION_WORKSPACE_RELEASE: &str = "workspace.release";
pub const OPERATION_WORKSPACE_RESOLVE: &str = "workspace.resolve";
pub const OPERATION_BOOTSTRAP: &str = "backend.bootstrap";
pub const OPERATION_REGISTRY_REGISTER_PROJECT: &str = "registry.register_project";
pub const OPERATION_REGISTRY_PROJECT_BRANCHES: &str = "registry.project_branches";
pub const OPERATION_REGISTRY_REGISTER_WORKSPACE: &str = "registry.register_workspace";
pub const OPERATION_REGISTRY_COMMAND: &str = "registry.command";

/// Registry mutation before any workspace has been selected. The daemon
/// safelists non-runtime commands; no synthetic workspace identity is needed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireRegistryCommandRequest {
    pub schema: u32,
    pub command: WireCommand,
}

/// A query request: the schema travels with the payload so a peer refuses a
/// version it cannot interpret instead of mis-decoding it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireQueryRequest {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    pub query: WireQuery,
}

/// A command request. Same schema discipline as [`WireQueryRequest`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireCommandRequest {
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
    pub command: WireCommand,
    /// Exact connection-owned responding epoch captured when a decision is
    /// submitted, not when an asynchronous command worker sends it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_grant: Option<u64>,
    /// Exact independent recovery consumer, captured at submission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_grant: Option<u64>,
    /// Optional caller-supplied idempotency key for cross-connection dedup and
    /// read-only outcome lookup (`request.intent_outcome`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_intent_id: Option<String>,
}

impl WireQueryRequest {
    pub fn new(workspace: WireWorkspaceKey, query: WireQuery) -> Self {
        Self {
            schema: WIRE_SCHEMA_VERSION,
            workspace,
            query,
        }
    }
}

impl WireCommandRequest {
    pub fn new(workspace: WireWorkspaceKey, command: WireCommand) -> Self {
        Self {
            schema: WIRE_SCHEMA_VERSION,
            workspace,
            command,
            permission_grant: None,
            recovery_grant: None,
            client_intent_id: None,
        }
    }

    pub fn check_schema(&self) -> Result<(), WireBackendError> {
        check(self.schema)
    }
}

impl WireQueryRequest {
    pub fn check_schema(&self) -> Result<(), WireBackendError> {
        check(self.schema)
    }
}

pub(super) fn check(schema: u32) -> Result<(), WireBackendError> {
    crate::check_schema(schema)
}

/// Every query name this build serves, in catalog order.
pub const QUERY_CATALOG: &[&str] = &[
    "terminal_agents",
    "registry",
    "agents",
    "project_agent_settings",
    "session_command_catalog",
    "session_commands",
    "discover_sessions",
    "session",
    "history",
    "session_history_page",
    "session_history_around",
    "preview_session_history",
    "settings",
    "resolve_file",
    "list_directory",
    "search_workspace_files",
    "preview_file",
    "load_file",
    "stat_file",
    "validate_workspace_release",
    "workspace_release_progress",
    "request_outcome",
];

/// Every command name this build serves, in catalog order.
pub const COMMAND_CATALOG: &[&str] = &[
    "acknowledge_queue_recovery",
    "claim_queue_recovery",
    "open_session",
    "open_session_at",
    "open_session_initialized",
    "create_session",
    "create_session_initialized",
    "create_session_with_project_agent",
    "ensure_session_runtime",
    "discover_session_commands",
    "prompt",
    "prompt_with_images",
    "rename_session",
    "set_session_title",
    "mark_read",
    "settings",
    "compact_session",
    "decide_permission",
    "clear_queue",
    "change_queue_item",
    "stop_work",
    "inspect_subagent_observation",
    "refresh_subagent_observation",
    "steer_subagent_observation",
    "cancel_subagent_inspection",
    "release_session",
    "prepare_session_close",
    "prepare_session_close_at",
    "prepare_session_close_at_by",
    "cancel_session_close",
    "commit_session_close",
    "respond_to_extension",
    "archive_session",
    "restore_session",
    "save_file",
    "register_project",
    "update_project",
    "rename_project",
    "set_project_agent",
    "remove_project",
    "register_workspace",
    "update_workspace",
    "rename_workspace",
    "remove_workspace",
    "prepare_workspace_release",
    "prepare_workspace_release_by",
    "approve_workspace_release",
    "cancel_workspace_release",
    "commit_workspace_release",
    "flush_persistence",
];
