//! Native Claude Code implementation of the neutral agent ports.
//!
//! Claude Code is driven as a long-lived `--print` child process speaking
//! bidirectional JSONL on stdio: the product sends prompts and control requests,
//! the agent sends normalized message frames and its own control requests. Every
//! wire detail stays inside this crate.
use std::{
    ffi::OsString,
    fmt::{Debug, Formatter},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use morino_agent_protocol::{
    AgentCapabilities, Capability, ToolDisplayProfile, process_host::ProcessHost,
};
use morino_domain::session::subagents::observation::{
    ObservationInspectRequest, ObservationSteerRequest, ObservationTarget,
};
use serde_json::Value;
mod catalog;
mod history;
mod process;
mod protocol;
mod runtime;
mod storage;
mod subagents;
mod tools;

pub use catalog::ClaudeCatalog;
pub use runtime::ClaudeHost;

/// Stable agent key. Configuration identity, not a product version.
pub const KEY: &str = "claude";

/// Exact raw UTF-8 prompt ceiling, shared by native dispatch and product preflight.
pub const MAX_PROMPT_BYTES: usize = 64 * 1024;

/// Whether this result is a genuine failed turn rather than a user interruption.
pub fn turn_failed(result: &Value) -> bool {
    protocol::turn_failed(result)
}

/// Whether this result records a user-requested interruption.
pub fn turn_interrupted(result: &Value) -> bool {
    protocol::turn_interrupted(result)
}

/// Captured launch policy. Construction never probes or starts the executable.
#[derive(Clone)]
pub struct ClaudeConfig {
    pub(crate) executable: PathBuf,
    pub(crate) startup_timeout: Duration,
    /// Override for the agent's configuration home (its own storage authority).
    pub(crate) native_home: Option<PathBuf>,
    /// Extra argv appended after the adapter's own flags.
    pub(crate) arguments: Vec<OsString>,
    /// Optional external stdio process container for live handoff across restarts.
    pub(crate) process_host: Option<Arc<dyn ProcessHost>>,
}

impl Debug for ClaudeConfig {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ClaudeConfig")
            .field("executable", &self.executable)
            .field("startup_timeout", &self.startup_timeout)
            .field("native_home", &self.native_home)
            .field("arguments", &self.arguments)
            .field("supervised", &self.process_host.is_some())
            .finish()
    }
}

impl Default for ClaudeConfig {
    fn default() -> Self {
        Self {
            executable: std::env::var_os("MORINO_CLAUDE_PATH")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("claude")),
            startup_timeout: Duration::from_secs(60),
            native_home: None,
            arguments: Vec::new(),
            process_host: None,
        }
    }
}

impl ClaudeConfig {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            ..Self::default()
        }
    }

    pub fn with_startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    /// Use an explicit native configuration home instead of the ambient one.
    pub fn with_native_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.native_home = Some(home.into());
        self
    }

    /// Append one argument to the native launch without interpreting it.
    pub fn with_argument(mut self, argument: impl Into<OsString>) -> Self {
        self.arguments.push(argument.into());
        self
    }

    /// Delegate child process custody to an external [`morino_agent_protocol::process_host::ProcessHost`].
    pub fn with_process_host(mut self, process_host: Arc<dyn ProcessHost>) -> Self {
        self.process_host = Some(process_host);
        self
    }
}

/// Bounded inspection message limit, shared with the product profile.
pub const MAX_INSPECTION_MESSAGES: usize = subagents::MAX_MESSAGES;

/// Allocate one subagent inspection request without touching a runtime.
pub fn new_subagent_inspection(
    target: ObservationTarget,
    limit: usize,
) -> Result<ObservationInspectRequest, String> {
    subagents::new_inspection_request(target, limit)
}

/// Allocate one subagent steering request. Delivery is only possible at an
/// agent's next tool boundary; the host reports that exact outcome.
pub fn new_subagent_steering(
    target: ObservationTarget,
    text: String,
) -> Result<ObservationSteerRequest, String> {
    subagents::new_steer_request(target, text, false)
}

/// Product-owned mapping from Claude Code tool names to presentation
/// categories. Unmatched names (including `mcp__<server>__<tool>`) stay generic.
pub fn tool_profile() -> ToolDisplayProfile {
    tools::profile()
}

/// Capabilities this adapter actually implements. Declaring less is allowed;
/// declaring more is the defect [`morino_agent_protocol::AgentCommandError::Unsupported`]
/// makes observable.
pub fn capabilities() -> AgentCapabilities {
    AgentCapabilities::none()
        .with(Capability::StreamingDeltas)
        .with(Capability::ToolEvents)
        .with(Capability::UsageReporting)
        .with(Capability::SavedHistory)
        .with(Capability::QueueSteering)
        .with(Capability::ModelSwitch)
        .with(Capability::ThinkingLevels)
        .with(Capability::SessionOptions)
        .with(Capability::SessionRename)
        .with(Capability::OfflineModelCatalog)
        .with(Capability::Approvals)
        .with(Capability::SubagentEvents)
        .with(Capability::SubagentControl)
}
