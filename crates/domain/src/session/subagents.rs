//! Session-scoped observations from the installed pi-subagents version-1 bridge.
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    event::SessionEvent, history::HistoryBatch, identity::SessionId, message::NormalizedMessage,
};
pub mod observation;

pub const STATUS_KIND: &str = "pi-subagents.async-status-snapshot";
pub const INSPECT_KIND: &str = "pi-subagents.inspect-reply";
pub const MAX_INSPECTION_BYTES: usize = 64 * 1024;
pub const MAX_INSPECTION_MESSAGES: usize = 200;
pub const MAX_RETAINED_INSPECTIONS: usize = 8;

/// Process-local provider state, including notices and wake messages in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionLiveness {
    pub active: bool,
    /// Only the owning provider can establish quiescence for a bounded tree.
    pub subagents_registered: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SubagentNodeKind {
    Subagent,
    Workflow,
    Step,
    HostStep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubagentState {
    Queued,
    Running,
    Complete,
    Failed,
    Partial,
    Paused,
    Stopped,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentActivity {
    pub state: Option<String>,
    pub current_tool: Option<String>,
    pub last_activity_at: Option<f64>,
    pub current_tool_started_at: Option<f64>,
    pub turn_count: Option<u64>,
    pub tool_count: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostMonitorKind {
    Command,
    Ci,
    Gate,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostMonitorState {
    Pending,
    Running,
    Done,
    Cancelled,
    Error,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostMonitorVerdict {
    Pass,
    Fail,
    Inconclusive,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentHostStep {
    pub kind: HostMonitorKind,
    pub provider: Option<String>,
    pub role: Option<String>,
    pub state: HostMonitorState,
    pub verdict: Option<HostMonitorVerdict>,
    pub reason_code: Option<String>,
    pub detail: Option<String>,
    pub target: Option<String>,
    pub stale: Option<bool>,
    pub report: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentNode {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_target: Option<observation::ObservationTarget>,
    pub kind: SubagentNodeKind,
    pub label: String,
    pub state: SubagentState,
    pub started_at: Option<f64>,
    pub updated_at: Option<f64>,
    pub ended_at: Option<f64>,
    pub activity: Option<SubagentActivity>,
    pub host_step: Option<SubagentHostStep>,
    #[serde(default)]
    pub children: Vec<SubagentNode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentCaps {
    pub max_runs: usize,
    pub max_children_per_node: usize,
    pub max_depth: usize,
    pub max_string_length: usize,
    pub max_serialized_bytes: usize,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentOmitted {
    pub runs: u64,
    pub children: u64,
    pub byte_limit_exceeded: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentSnapshot {
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_companion: Option<ObservationCompanion>,
    pub version: u32,
    pub generated_at: f64,
    pub caps: SubagentCaps,
    pub omitted: SubagentOmitted,
    pub runs: Vec<SubagentNode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationCompanion {
    pub version: u32,
    pub owner_session_uuid: String,
    pub epoch: String,
}

impl SubagentSnapshot {
    /// A bounded status tree cannot prove quiescence when it omitted work.
    /// Live descendants retain their parent even after its outer step completes.
    pub fn blocks_parent_retirement(&self) -> bool {
        self.omitted.runs > 0
            || self.omitted.children > 0
            || self.omitted.byte_limit_exceeded
            || self.runs.iter().any(SubagentNode::blocks_parent_retirement)
    }
}

impl SubagentNode {
    fn blocks_parent_retirement(&self) -> bool {
        matches!(self.state, SubagentState::Queued | SubagentState::Running)
            || self.host_step.as_ref().is_some_and(|step| {
                matches!(
                    step.state,
                    HostMonitorState::Pending | HostMonitorState::Running
                )
            })
            || self.children.iter().any(Self::blocks_parent_retirement)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InspectionMessageKind {
    #[serde(rename = "text")]
    Text,
    #[serde(rename = "toolCall")]
    ToolCall,
    #[serde(rename = "toolResult")]
    ToolResult,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectionMessage {
    /// Implementation-normalized evidence; never deserialized from source JSON.
    #[serde(skip)]
    pub normalized: Option<Box<ChildMessageEvidence>>,
    /// Original bounded message envelope, when supplied by the capture owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_message: Option<Value>,
    /// Original tool progress/end event; never a committed message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_event: Option<Value>,
    /// Actual producer tool identity, never a presentation key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<observation::ObservationStreamPhase>,
    pub role: String,
    pub kind: InspectionMessageKind,
    pub text: String,
    pub name: Option<String>,
    pub is_error: Option<bool>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectionTruncated {
    pub task: bool,
    pub messages: u64,
    pub final_output: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectionErrorCode {
    InvalidRequest,
    NotFound,
    ForeignSession,
    Stale,
    NoActiveSession,
    Internal,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectionError {
    pub code: InspectionErrorCode,
    pub message: String,
}
/// Typed, bounded child message and tool execution facts from the adapter.
#[derive(Clone, Debug, PartialEq)]
pub struct ChildMessageEvidence {
    pub message: NormalizedMessage,
    pub execution: Vec<SessionEvent>,
    pub append_message: bool,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildHistorySource {
    pub path: PathBuf,
    pub session: SessionId,
}

/// Original Pi JSONL records. Absence means unsupported; an empty entries array
/// is a successful read. A bounded tail does not prove complete ancestry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildSessionHistory {
    /// Validated explicit source locator; raw JSON grants no read authority.
    #[serde(skip)]
    pub locator: Option<ChildHistorySource>,
    pub version: u32,
    pub session_id: Option<String>,
    pub leaf_id: Option<String>,
    /// Execution-owned final leaf. Unlike a bounded tail's leaf, this pins the
    /// complete replay to this attempt even if a successor reuses the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_leaf_id: Option<String>,
    /// Exact delegated task entry from a fresh child; not guessed in fork history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_entry_id: Option<String>,
    pub entries: Vec<Value>,
    pub truncated: ChildHistoryTruncated,
    pub error: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChildHistoryTruncated {
    pub earlier: bool,
    pub oversized_records: u64,
    pub malformed_records: u64,
    pub partial_records: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentInspectReply {
    #[serde(default)]
    pub history: Option<ChildSessionHistory>,
    pub kind: String,
    pub version: u32,
    pub request_id: String,
    pub async_id: Option<String>,
    pub child_id: Option<String>,
    pub status: Option<SubagentState>,
    pub label: Option<String>,
    pub task: Option<String>,
    #[serde(default)]
    pub messages: Vec<InspectionMessage>,
    pub final_output: Option<String>,
    pub truncated: Option<InspectionTruncated>,
    pub error: Option<InspectionError>,
}

/// Presentation adapter for admitted observation evidence and its original source.
/// This is not an additional wire decoder or retained inspection store.
#[derive(Clone, Debug, PartialEq)]
pub struct SubagentInspection {
    pub history: Option<HistoryBatch>,
    pub reply: SubagentInspectReply,
    pub source: String,
}

/// The widget's retraction ends live status but does not erase delivered replies.
#[derive(Clone, Debug, PartialEq)]
pub enum SubagentEvent {
    Snapshot(Option<Box<SubagentSnapshot>>),
    Observation(observation::ObservationEvent),
    Malformed { widget_key: String, message: String },
}

/// Exact observation target; presentation identities are never parsed into targets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubagentInspectionTarget {
    Observation(observation::ObservationTarget),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SubagentInspectionRequest {
    Observation(observation::ObservationInspectRequest),
}
impl SubagentInspectionRequest {
    pub fn request_id(&self) -> &str {
        match self {
            Self::Observation(request) => &request.request_id,
        }
    }
    pub fn target(&self) -> SubagentInspectionTarget {
        match self {
            Self::Observation(request) => {
                SubagentInspectionTarget::Observation(request.target.clone())
            }
        }
    }
}

#[cfg(test)]
mod tests;
