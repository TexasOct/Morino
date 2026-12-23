//! Source-owned presentation facts. Categories never authorize execution.
use serde::{Deserialize, Serialize};

use super::activity::ActivityState;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ToolCategory {
    Read,
    Write,
    Edit,
    Search,
    Execute,
    Network,
    Delegate,
    Plan,
    /// An observed action assessment, not permission or execution authority.
    Review,
    #[default]
    Generic,
}

/// Observed terminal facts, not an execution or input-waiting authority.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalObservation {
    /// Provider process handle, not necessarily an operating-system PID.
    pub process_id: Option<String>,
    pub origin: Option<TerminalOrigin>,
    /// Exact last observed input. An empty string means an explicit poll;
    /// None means no interaction was observed, not an empty poll.
    pub last_input: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TerminalOrigin {
    Agent,
    UserShell,
    Startup,
    Interaction,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ToolPresentation {
    pub category: ToolCategory,
    pub target: Option<String>,
    pub preview: String,
    /// Source-validated command input; absent is not inferred from the name.
    pub command: Option<String>,
    /// Exact invocation payloads eligible for neighboring fence correspondence.
    /// These are presentation evidence, never proof of execution or success.
    pub execution_sources: Vec<String>,
    pub state: Option<ActivityState>,
    pub terminal: Option<TerminalObservation>,
}
