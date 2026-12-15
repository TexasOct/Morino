//! Owned mirrors for subagent and observation payloads.
//!
//! Execution-owned fields (`normalized`, `locator`, retired epoch bookkeeping)
//! stay inside the daemon. Wire values carry producer evidence and producer
//! timestamps only.

use std::collections::VecDeque;

use octarium_domain::session::subagents as domain_subagents;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::WireHistoryBatch;

macro_rules! unit_enum_conversions {
    ($wire:ident, $domain:path, [$($variant:ident),+ $(,)?]) => {
        impl From<&$domain> for $wire {
            fn from(value: &$domain) -> Self {
                match value {
                    $(<$domain>::$variant => Self::$variant,)+
                }
            }
        }
        impl From<$domain> for $wire {
            fn from(value: $domain) -> Self {
                (&value).into()
            }
        }
        impl From<$wire> for $domain {
            fn from(value: $wire) -> Self {
                match value {
                    $($wire::$variant => Self::$variant,)+
                }
            }
        }
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSessionLiveness {
    pub active: bool,
    pub subagents_registered: bool,
}

impl From<&domain_subagents::SessionLiveness> for WireSessionLiveness {
    fn from(value: &domain_subagents::SessionLiveness) -> Self {
        Self {
            active: value.active,
            subagents_registered: value.subagents_registered,
        }
    }
}

impl From<WireSessionLiveness> for domain_subagents::SessionLiveness {
    fn from(value: WireSessionLiveness) -> Self {
        Self {
            active: value.active,
            subagents_registered: value.subagents_registered,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireSubagentNodeKind {
    Subagent,
    Workflow,
    Step,
    HostStep,
}

unit_enum_conversions!(
    WireSubagentNodeKind,
    domain_subagents::SubagentNodeKind,
    [Subagent, Workflow, Step, HostStep]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireSubagentState {
    Queued,
    Running,
    Complete,
    Failed,
    Partial,
    Paused,
    Stopped,
    Rejected,
}

unit_enum_conversions!(
    WireSubagentState,
    domain_subagents::SubagentState,
    [
        Queued, Running, Complete, Failed, Partial, Paused, Stopped, Rejected
    ]
);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSubagentActivity {
    pub state: Option<String>,
    pub current_tool: Option<String>,
    pub last_activity_at: Option<f64>,
    pub current_tool_started_at: Option<f64>,
    pub turn_count: Option<u64>,
    pub tool_count: Option<u64>,
}

impl From<&domain_subagents::SubagentActivity> for WireSubagentActivity {
    fn from(value: &domain_subagents::SubagentActivity) -> Self {
        Self {
            state: value.state.clone(),
            current_tool: value.current_tool.clone(),
            last_activity_at: value.last_activity_at,
            current_tool_started_at: value.current_tool_started_at,
            turn_count: value.turn_count,
            tool_count: value.tool_count,
        }
    }
}

impl From<WireSubagentActivity> for domain_subagents::SubagentActivity {
    fn from(value: WireSubagentActivity) -> Self {
        Self {
            state: value.state,
            current_tool: value.current_tool,
            last_activity_at: value.last_activity_at,
            current_tool_started_at: value.current_tool_started_at,
            turn_count: value.turn_count,
            tool_count: value.tool_count,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireHostMonitorKind {
    Command,
    Ci,
    Gate,
}

unit_enum_conversions!(
    WireHostMonitorKind,
    domain_subagents::HostMonitorKind,
    [Command, Ci, Gate]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireHostMonitorState {
    Pending,
    Running,
    Done,
    Cancelled,
    Error,
}

unit_enum_conversions!(
    WireHostMonitorState,
    domain_subagents::HostMonitorState,
    [Pending, Running, Done, Cancelled, Error]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireHostMonitorVerdict {
    Pass,
    Fail,
    Inconclusive,
}

unit_enum_conversions!(
    WireHostMonitorVerdict,
    domain_subagents::HostMonitorVerdict,
    [Pass, Fail, Inconclusive]
);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSubagentHostStep {
    pub kind: WireHostMonitorKind,
    pub provider: Option<String>,
    pub role: Option<String>,
    pub state: WireHostMonitorState,
    pub verdict: Option<WireHostMonitorVerdict>,
    pub reason_code: Option<String>,
    pub detail: Option<String>,
    pub target: Option<String>,
    pub stale: Option<bool>,
    pub report: Option<String>,
}

impl From<&domain_subagents::SubagentHostStep> for WireSubagentHostStep {
    fn from(value: &domain_subagents::SubagentHostStep) -> Self {
        Self {
            kind: value.kind.into(),
            provider: value.provider.clone(),
            role: value.role.clone(),
            state: value.state.into(),
            verdict: value.verdict.map(Into::into),
            reason_code: value.reason_code.clone(),
            detail: value.detail.clone(),
            target: value.target.clone(),
            stale: value.stale,
            report: value.report.clone(),
        }
    }
}

impl From<WireSubagentHostStep> for domain_subagents::SubagentHostStep {
    fn from(value: WireSubagentHostStep) -> Self {
        Self {
            kind: value.kind.into(),
            provider: value.provider,
            role: value.role,
            state: value.state.into(),
            verdict: value.verdict.map(Into::into),
            reason_code: value.reason_code,
            detail: value.detail,
            target: value.target,
            stale: value.stale,
            report: value.report,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationIdentity {
    pub owner_session_uuid: String,
    pub provider_id: String,
    pub run_id: String,
    pub node_id: String,
}

impl From<&domain_subagents::observation::ObservationIdentity> for WireObservationIdentity {
    fn from(value: &domain_subagents::observation::ObservationIdentity) -> Self {
        Self {
            owner_session_uuid: value.owner_session_uuid.clone(),
            provider_id: value.provider_id.clone(),
            run_id: value.run_id.clone(),
            node_id: value.node_id.clone(),
        }
    }
}

impl From<WireObservationIdentity> for domain_subagents::observation::ObservationIdentity {
    fn from(value: WireObservationIdentity) -> Self {
        Self {
            owner_session_uuid: value.owner_session_uuid,
            provider_id: value.provider_id,
            run_id: value.run_id,
            node_id: value.node_id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireObservationTarget {
    #[serde(flatten)]
    pub identity: WireObservationIdentity,
    pub epoch: String,
}

impl From<&domain_subagents::observation::ObservationTarget> for WireObservationTarget {
    fn from(value: &domain_subagents::observation::ObservationTarget) -> Self {
        Self {
            identity: (&value.identity).into(),
            epoch: value.epoch.clone(),
        }
    }
}

impl From<WireObservationTarget> for domain_subagents::observation::ObservationTarget {
    fn from(value: WireObservationTarget) -> Self {
        Self {
            identity: value.identity.into(),
            epoch: value.epoch,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSubagentNode {
    pub id: String,
    pub observation_target: Option<WireObservationTarget>,
    pub kind: WireSubagentNodeKind,
    pub label: String,
    pub state: WireSubagentState,
    pub started_at: Option<f64>,
    pub updated_at: Option<f64>,
    pub ended_at: Option<f64>,
    pub activity: Option<WireSubagentActivity>,
    pub host_step: Option<WireSubagentHostStep>,
    pub children: Vec<WireSubagentNode>,
}

impl From<&domain_subagents::SubagentNode> for WireSubagentNode {
    fn from(value: &domain_subagents::SubagentNode) -> Self {
        Self {
            id: value.id.clone(),
            observation_target: value.observation_target.as_ref().map(Into::into),
            kind: value.kind.into(),
            label: value.label.clone(),
            state: value.state.into(),
            started_at: value.started_at,
            updated_at: value.updated_at,
            ended_at: value.ended_at,
            activity: value.activity.as_ref().map(Into::into),
            host_step: value.host_step.as_ref().map(Into::into),
            children: value.children.iter().map(Into::into).collect(),
        }
    }
}

impl From<WireSubagentNode> for domain_subagents::SubagentNode {
    fn from(value: WireSubagentNode) -> Self {
        Self {
            id: value.id,
            observation_target: value.observation_target.map(Into::into),
            kind: value.kind.into(),
            label: value.label,
            state: value.state.into(),
            started_at: value.started_at,
            updated_at: value.updated_at,
            ended_at: value.ended_at,
            activity: value.activity.map(Into::into),
            host_step: value.host_step.map(Into::into),
            children: value.children.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSubagentCaps {
    pub max_runs: usize,
    pub max_children_per_node: usize,
    pub max_depth: usize,
    pub max_string_length: usize,
    pub max_serialized_bytes: usize,
}

impl From<&domain_subagents::SubagentCaps> for WireSubagentCaps {
    fn from(value: &domain_subagents::SubagentCaps) -> Self {
        Self {
            max_runs: value.max_runs,
            max_children_per_node: value.max_children_per_node,
            max_depth: value.max_depth,
            max_string_length: value.max_string_length,
            max_serialized_bytes: value.max_serialized_bytes,
        }
    }
}

impl From<WireSubagentCaps> for domain_subagents::SubagentCaps {
    fn from(value: WireSubagentCaps) -> Self {
        Self {
            max_runs: value.max_runs,
            max_children_per_node: value.max_children_per_node,
            max_depth: value.max_depth,
            max_string_length: value.max_string_length,
            max_serialized_bytes: value.max_serialized_bytes,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSubagentOmitted {
    pub runs: u64,
    pub children: u64,
    pub byte_limit_exceeded: bool,
}

impl From<&domain_subagents::SubagentOmitted> for WireSubagentOmitted {
    fn from(value: &domain_subagents::SubagentOmitted) -> Self {
        Self {
            runs: value.runs,
            children: value.children,
            byte_limit_exceeded: value.byte_limit_exceeded,
        }
    }
}

impl From<WireSubagentOmitted> for domain_subagents::SubagentOmitted {
    fn from(value: WireSubagentOmitted) -> Self {
        Self {
            runs: value.runs,
            children: value.children,
            byte_limit_exceeded: value.byte_limit_exceeded,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationCompanion {
    pub version: u32,
    pub owner_session_uuid: String,
    pub epoch: String,
}

impl From<&domain_subagents::ObservationCompanion> for WireObservationCompanion {
    fn from(value: &domain_subagents::ObservationCompanion) -> Self {
        Self {
            version: value.version,
            owner_session_uuid: value.owner_session_uuid.clone(),
            epoch: value.epoch.clone(),
        }
    }
}

impl From<WireObservationCompanion> for domain_subagents::ObservationCompanion {
    fn from(value: WireObservationCompanion) -> Self {
        Self {
            version: value.version,
            owner_session_uuid: value.owner_session_uuid,
            epoch: value.epoch,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireSubagentSnapshot {
    pub kind: String,
    pub observation_companion: Option<WireObservationCompanion>,
    pub version: u32,
    pub generated_at: f64,
    pub caps: WireSubagentCaps,
    pub omitted: WireSubagentOmitted,
    pub runs: Vec<WireSubagentNode>,
}

impl From<&domain_subagents::SubagentSnapshot> for WireSubagentSnapshot {
    fn from(value: &domain_subagents::SubagentSnapshot) -> Self {
        Self {
            kind: value.kind.clone(),
            observation_companion: value.observation_companion.as_ref().map(Into::into),
            version: value.version,
            generated_at: value.generated_at,
            caps: (&value.caps).into(),
            omitted: (&value.omitted).into(),
            runs: value.runs.iter().map(Into::into).collect(),
        }
    }
}

impl From<WireSubagentSnapshot> for domain_subagents::SubagentSnapshot {
    fn from(value: WireSubagentSnapshot) -> Self {
        Self {
            kind: value.kind,
            observation_companion: value.observation_companion.map(Into::into),
            version: value.version,
            generated_at: value.generated_at,
            caps: value.caps.into(),
            omitted: value.omitted.into(),
            runs: value.runs.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireObservationNodeKind {
    Run,
    Agent,
    HostStep,
}

unit_enum_conversions!(
    WireObservationNodeKind,
    domain_subagents::observation::ObservationNodeKind,
    [Run, Agent, HostStep]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireObservationFreshness {
    Live,
    LastKnown,
    Disconnected,
}

unit_enum_conversions!(
    WireObservationFreshness,
    domain_subagents::observation::ObservationFreshness,
    [Live, LastKnown, Disconnected]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireObservationExecution {
    Foreground,
    Async,
}

unit_enum_conversions!(
    WireObservationExecution,
    domain_subagents::observation::ObservationExecution,
    [Foreground, Async]
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireObservationRunner {
    pub kind: String,
    pub provider: Option<String>,
    pub machine: Option<String>,
}

impl From<&domain_subagents::observation::ObservationRunner> for WireObservationRunner {
    fn from(value: &domain_subagents::observation::ObservationRunner) -> Self {
        Self {
            kind: value.kind.clone(),
            provider: value.provider.clone(),
            machine: value.machine.clone(),
        }
    }
}

impl From<WireObservationRunner> for domain_subagents::observation::ObservationRunner {
    fn from(value: WireObservationRunner) -> Self {
        Self {
            kind: value.kind,
            provider: value.provider,
            machine: value.machine,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireObservationControls {
    pub steer: bool,
}

impl From<&domain_subagents::observation::ObservationControls> for WireObservationControls {
    fn from(value: &domain_subagents::observation::ObservationControls) -> Self {
        Self { steer: value.steer }
    }
}

impl From<WireObservationControls> for domain_subagents::observation::ObservationControls {
    fn from(value: WireObservationControls) -> Self {
        Self { steer: value.steer }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationNode {
    pub identity: WireObservationIdentity,
    pub parent: Option<WireObservationIdentity>,
    pub kind: WireObservationNodeKind,
    pub label: String,
    pub state: WireSubagentState,
    pub mode: Option<String>,
    pub execution: Option<WireObservationExecution>,
    pub detached: bool,
    pub workflow_key: Option<String>,
    pub predecessor: Option<WireObservationIdentity>,
    pub context: Option<String>,
    pub runner: Option<WireObservationRunner>,
    pub freshness: Option<WireObservationFreshness>,
    pub controls: Option<WireObservationControls>,
    pub started_at: Option<f64>,
    pub updated_at: Option<f64>,
    pub ended_at: Option<f64>,
    pub activity: Option<WireSubagentActivity>,
    pub host_step: Option<WireSubagentHostStep>,
    pub children: Vec<WireObservationNode>,
}

impl From<&domain_subagents::observation::ObservationNode> for WireObservationNode {
    fn from(value: &domain_subagents::observation::ObservationNode) -> Self {
        Self {
            identity: (&value.identity).into(),
            parent: value.parent.as_ref().map(Into::into),
            kind: value.kind.into(),
            label: value.label.clone(),
            state: value.state.into(),
            mode: value.mode.clone(),
            execution: value.execution.map(Into::into),
            detached: value.detached,
            workflow_key: value.workflow_key.clone(),
            predecessor: value.predecessor.as_ref().map(Into::into),
            context: value.context.clone(),
            runner: value.runner.as_ref().map(Into::into),
            freshness: value.freshness.map(Into::into),
            controls: value.controls.as_ref().map(Into::into),
            started_at: value.started_at,
            updated_at: value.updated_at,
            ended_at: value.ended_at,
            activity: value.activity.as_ref().map(Into::into),
            host_step: value.host_step.as_ref().map(Into::into),
            children: value.children.iter().map(Into::into).collect(),
        }
    }
}

impl From<WireObservationNode> for domain_subagents::observation::ObservationNode {
    fn from(value: WireObservationNode) -> Self {
        Self {
            identity: value.identity.into(),
            parent: value.parent.map(Into::into),
            kind: value.kind.into(),
            label: value.label,
            state: value.state.into(),
            mode: value.mode,
            execution: value.execution.map(Into::into),
            detached: value.detached,
            workflow_key: value.workflow_key,
            predecessor: value.predecessor.map(Into::into),
            context: value.context,
            runner: value.runner.map(Into::into),
            freshness: value.freshness.map(Into::into),
            controls: value.controls.map(Into::into),
            started_at: value.started_at,
            updated_at: value.updated_at,
            ended_at: value.ended_at,
            activity: value.activity.map(Into::into),
            host_step: value.host_step.map(Into::into),
            children: value.children.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireObservationCoverage {
    pub complete: bool,
    pub modes: Vec<String>,
    pub limitations: Vec<String>,
}

impl From<&domain_subagents::observation::ObservationCoverage> for WireObservationCoverage {
    fn from(value: &domain_subagents::observation::ObservationCoverage) -> Self {
        Self {
            complete: value.complete,
            modes: value.modes.clone(),
            limitations: value.limitations.clone(),
        }
    }
}

impl From<WireObservationCoverage> for domain_subagents::observation::ObservationCoverage {
    fn from(value: WireObservationCoverage) -> Self {
        Self {
            complete: value.complete,
            modes: value.modes,
            limitations: value.limitations,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireObservationOmitted {
    pub roots: u64,
    pub nodes: u64,
    pub history: u64,
}

impl From<&domain_subagents::observation::ObservationOmitted> for WireObservationOmitted {
    fn from(value: &domain_subagents::observation::ObservationOmitted) -> Self {
        Self {
            roots: value.roots,
            nodes: value.nodes,
            history: value.history,
        }
    }
}

impl From<WireObservationOmitted> for domain_subagents::observation::ObservationOmitted {
    fn from(value: WireObservationOmitted) -> Self {
        Self {
            roots: value.roots,
            nodes: value.nodes,
            history: value.history,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationSnapshot {
    pub kind: String,
    pub inventory_mode: Option<String>,
    pub version: u32,
    pub owner_session_uuid: String,
    pub epoch: String,
    pub revision: u64,
    pub coverage: WireObservationCoverage,
    pub roots: Vec<WireObservationNode>,
    pub active_executions: u64,
    pub omitted: WireObservationOmitted,
    pub history_error: Option<String>,
}

impl From<&domain_subagents::observation::ObservationSnapshot> for WireObservationSnapshot {
    fn from(value: &domain_subagents::observation::ObservationSnapshot) -> Self {
        Self {
            kind: value.kind.clone(),
            inventory_mode: value.inventory_mode.clone(),
            version: value.version,
            owner_session_uuid: value.owner_session_uuid.clone(),
            epoch: value.epoch.clone(),
            revision: value.revision,
            coverage: (&value.coverage).into(),
            roots: value.roots.iter().map(Into::into).collect(),
            active_executions: value.active_executions,
            omitted: (&value.omitted).into(),
            history_error: value.history_error.clone(),
        }
    }
}

impl From<WireObservationSnapshot> for domain_subagents::observation::ObservationSnapshot {
    fn from(value: WireObservationSnapshot) -> Self {
        Self {
            kind: value.kind,
            inventory_mode: value.inventory_mode,
            version: value.version,
            owner_session_uuid: value.owner_session_uuid,
            epoch: value.epoch,
            revision: value.revision,
            coverage: value.coverage.into(),
            roots: value.roots.into_iter().map(Into::into).collect(),
            active_executions: value.active_executions,
            omitted: value.omitted.into(),
            history_error: value.history_error,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireObservationField {
    Available,
    Unattributed,
    Absent,
    Unsupported,
    Unavailable,
}

unit_enum_conversions!(
    WireObservationField,
    domain_subagents::observation::ObservationField,
    [Available, Unattributed, Absent, Unsupported, Unavailable]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireObservationFields {
    pub task: WireObservationField,
    pub transcript: WireObservationField,
    pub output: WireObservationField,
}

impl From<&domain_subagents::observation::ObservationFields> for WireObservationFields {
    fn from(value: &domain_subagents::observation::ObservationFields) -> Self {
        Self {
            task: value.task.into(),
            transcript: value.transcript.into(),
            output: value.output.into(),
        }
    }
}

impl From<WireObservationFields> for domain_subagents::observation::ObservationFields {
    fn from(value: WireObservationFields) -> Self {
        Self {
            task: value.task.into(),
            transcript: value.transcript.into(),
            output: value.output.into(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireObservationFieldErrors {
    pub transcript: Option<String>,
    pub output: Option<String>,
}

impl From<&domain_subagents::observation::ObservationFieldErrors> for WireObservationFieldErrors {
    fn from(value: &domain_subagents::observation::ObservationFieldErrors) -> Self {
        Self {
            transcript: value.transcript.clone(),
            output: value.output.clone(),
        }
    }
}

impl From<WireObservationFieldErrors> for domain_subagents::observation::ObservationFieldErrors {
    fn from(value: WireObservationFieldErrors) -> Self {
        Self {
            transcript: value.transcript,
            output: value.output,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationTruncated {
    pub task: bool,
    pub messages: u64,
    pub final_output: bool,
    pub transcript: bool,
}

impl From<&domain_subagents::observation::ObservationTruncated> for WireObservationTruncated {
    fn from(value: &domain_subagents::observation::ObservationTruncated) -> Self {
        Self {
            task: value.task,
            messages: value.messages,
            final_output: value.final_output,
            transcript: value.transcript,
        }
    }
}

impl From<WireObservationTruncated> for domain_subagents::observation::ObservationTruncated {
    fn from(value: WireObservationTruncated) -> Self {
        Self {
            task: value.task,
            messages: value.messages,
            final_output: value.final_output,
            transcript: value.transcript,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireObservationStreamPhase {
    Streaming,
    Complete,
}

unit_enum_conversions!(
    WireObservationStreamPhase,
    domain_subagents::observation::ObservationStreamPhase,
    [Streaming, Complete]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WireInspectionMessageKind {
    Text,
    ToolCall,
    ToolResult,
}

impl From<&domain_subagents::InspectionMessageKind> for WireInspectionMessageKind {
    fn from(value: &domain_subagents::InspectionMessageKind) -> Self {
        match value {
            domain_subagents::InspectionMessageKind::Text => Self::Text,
            domain_subagents::InspectionMessageKind::ToolCall => Self::ToolCall,
            domain_subagents::InspectionMessageKind::ToolResult => Self::ToolResult,
        }
    }
}

impl From<WireInspectionMessageKind> for domain_subagents::InspectionMessageKind {
    fn from(value: WireInspectionMessageKind) -> Self {
        match value {
            WireInspectionMessageKind::Text => Self::Text,
            WireInspectionMessageKind::ToolCall => Self::ToolCall,
            WireInspectionMessageKind::ToolResult => Self::ToolResult,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationStreamMessage {
    pub raw_message: Option<Value>,
    pub tool_event: Option<Value>,
    pub message_key: Option<String>,
    pub block_offset: Option<usize>,
    pub tool_call_id: Option<String>,
    pub content: Option<Vec<Value>>,
    pub key: String,
    pub role: String,
    pub kind: WireInspectionMessageKind,
    pub text: String,
    pub name: Option<String>,
    pub is_error: bool,
    pub phase: WireObservationStreamPhase,
    pub canonical_id: Option<String>,
}

impl From<&domain_subagents::observation::ObservationStreamMessage>
    for WireObservationStreamMessage
{
    fn from(value: &domain_subagents::observation::ObservationStreamMessage) -> Self {
        Self {
            raw_message: value.raw_message.clone(),
            tool_event: value.tool_event.clone(),
            message_key: value.message_key.clone(),
            block_offset: value.block_offset,
            tool_call_id: value.tool_call_id.clone(),
            content: value.content.clone(),
            key: value.key.clone(),
            role: value.role.clone(),
            kind: (&value.kind).into(),
            text: value.text.clone(),
            name: value.name.clone(),
            is_error: value.is_error,
            phase: value.phase.into(),
            canonical_id: value.canonical_id.clone(),
        }
    }
}

impl From<WireObservationStreamMessage>
    for domain_subagents::observation::ObservationStreamMessage
{
    fn from(value: WireObservationStreamMessage) -> Self {
        Self {
            normalized: None,
            raw_message: value.raw_message,
            tool_event: value.tool_event,
            message_key: value.message_key,
            block_offset: value.block_offset,
            tool_call_id: value.tool_call_id,
            content: value.content,
            key: value.key,
            role: value.role,
            kind: value.kind.into(),
            text: value.text,
            name: value.name,
            is_error: value.is_error,
            phase: value.phase.into(),
            canonical_id: value.canonical_id,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationMetadata {
    pub model: Option<String>,
    pub provider: Option<String>,
    pub thinking: Option<String>,
    pub context_tokens: Option<u64>,
    pub context_window: Option<u64>,
}

impl From<&domain_subagents::observation::ObservationMetadata> for WireObservationMetadata {
    fn from(value: &domain_subagents::observation::ObservationMetadata) -> Self {
        Self {
            model: value.model.clone(),
            provider: value.provider.clone(),
            thinking: value.thinking.clone(),
            context_tokens: value.context_tokens,
            context_window: value.context_window,
        }
    }
}

impl From<WireObservationMetadata> for domain_subagents::observation::ObservationMetadata {
    fn from(value: WireObservationMetadata) -> Self {
        Self {
            model: value.model,
            provider: value.provider,
            thinking: value.thinking,
            context_tokens: value.context_tokens,
            context_window: value.context_window,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationContentLoss {
    pub canonical_ids: Vec<String>,
    pub unidentified: bool,
}

impl From<&domain_subagents::observation::ObservationContentLoss> for WireObservationContentLoss {
    fn from(value: &domain_subagents::observation::ObservationContentLoss) -> Self {
        Self {
            canonical_ids: value.canonical_ids.clone(),
            unidentified: value.unidentified,
        }
    }
}

impl From<WireObservationContentLoss> for domain_subagents::observation::ObservationContentLoss {
    fn from(value: WireObservationContentLoss) -> Self {
        let mut content_loss = Self::default();
        content_loss.canonical_ids = value.canonical_ids;
        content_loss.unidentified = value.unidentified;
        content_loss
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationStream {
    pub attempt: String,
    pub sequence: u64,
    pub session_id: String,
    pub committed_through: Option<String>,
    pub task_entry_id: Option<String>,
    pub task_message_key: Option<String>,
    pub metadata: Option<WireObservationMetadata>,
    pub content_loss: Option<WireObservationContentLoss>,
    pub messages: Vec<WireObservationStreamMessage>,
}

impl From<&domain_subagents::observation::ObservationStream> for WireObservationStream {
    fn from(value: &domain_subagents::observation::ObservationStream) -> Self {
        Self {
            attempt: value.attempt.clone(),
            sequence: value.sequence,
            session_id: value.session_id.clone(),
            committed_through: value.committed_through.clone(),
            task_entry_id: value.task_entry_id.clone(),
            task_message_key: value.task_message_key.clone(),
            metadata: value.metadata.as_ref().map(Into::into),
            content_loss: value.content_loss.as_ref().map(Into::into),
            messages: value.messages.iter().map(Into::into).collect(),
        }
    }
}

impl From<WireObservationStream> for domain_subagents::observation::ObservationStream {
    fn from(value: WireObservationStream) -> Self {
        Self {
            attempt: value.attempt,
            sequence: value.sequence,
            session_id: value.session_id,
            committed_through: value.committed_through,
            task_entry_id: value.task_entry_id,
            task_message_key: value.task_message_key,
            metadata: value.metadata.map(Into::into),
            content_loss: value.content_loss.map(Into::into),
            messages: value.messages.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireInspectionMessage {
    pub raw_message: Option<Value>,
    pub tool_event: Option<Value>,
    pub tool_call_id: Option<String>,
    pub content: Option<Vec<Value>>,
    pub phase: Option<WireObservationStreamPhase>,
    pub role: String,
    pub kind: WireInspectionMessageKind,
    pub text: String,
    pub name: Option<String>,
    pub is_error: Option<bool>,
}

impl From<&domain_subagents::InspectionMessage> for WireInspectionMessage {
    fn from(value: &domain_subagents::InspectionMessage) -> Self {
        Self {
            raw_message: value.raw_message.clone(),
            tool_event: value.tool_event.clone(),
            tool_call_id: value.tool_call_id.clone(),
            content: value.content.clone(),
            phase: value.phase.map(Into::into),
            role: value.role.clone(),
            kind: (&value.kind).into(),
            text: value.text.clone(),
            name: value.name.clone(),
            is_error: value.is_error,
        }
    }
}

impl From<WireInspectionMessage> for domain_subagents::InspectionMessage {
    fn from(value: WireInspectionMessage) -> Self {
        Self {
            normalized: None,
            raw_message: value.raw_message,
            tool_event: value.tool_event,
            tool_call_id: value.tool_call_id,
            content: value.content,
            phase: value.phase.map(Into::into),
            role: value.role,
            kind: value.kind.into(),
            text: value.text,
            name: value.name,
            is_error: value.is_error,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireInspectionTruncated {
    pub task: bool,
    pub messages: u64,
    pub final_output: bool,
}

impl From<&domain_subagents::InspectionTruncated> for WireInspectionTruncated {
    fn from(value: &domain_subagents::InspectionTruncated) -> Self {
        Self {
            task: value.task,
            messages: value.messages,
            final_output: value.final_output,
        }
    }
}

impl From<WireInspectionTruncated> for domain_subagents::InspectionTruncated {
    fn from(value: WireInspectionTruncated) -> Self {
        Self {
            task: value.task,
            messages: value.messages,
            final_output: value.final_output,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireInspectionErrorCode {
    InvalidRequest,
    NotFound,
    ForeignSession,
    Stale,
    NoActiveSession,
    Internal,
}

unit_enum_conversions!(
    WireInspectionErrorCode,
    domain_subagents::InspectionErrorCode,
    [
        InvalidRequest,
        NotFound,
        ForeignSession,
        Stale,
        NoActiveSession,
        Internal
    ]
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireInspectionError {
    pub code: WireInspectionErrorCode,
    pub message: String,
}

impl From<&domain_subagents::InspectionError> for WireInspectionError {
    fn from(value: &domain_subagents::InspectionError) -> Self {
        Self {
            code: value.code.into(),
            message: value.message.clone(),
        }
    }
}

impl From<WireInspectionError> for domain_subagents::InspectionError {
    fn from(value: WireInspectionError) -> Self {
        Self {
            code: value.code.into(),
            message: value.message,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireChildHistoryTruncated {
    pub earlier: bool,
    pub oversized_records: u64,
    pub malformed_records: u64,
    pub partial_records: u64,
}

impl From<&domain_subagents::ChildHistoryTruncated> for WireChildHistoryTruncated {
    fn from(value: &domain_subagents::ChildHistoryTruncated) -> Self {
        Self {
            earlier: value.earlier,
            oversized_records: value.oversized_records,
            malformed_records: value.malformed_records,
            partial_records: value.partial_records,
        }
    }
}

impl From<WireChildHistoryTruncated> for domain_subagents::ChildHistoryTruncated {
    fn from(value: WireChildHistoryTruncated) -> Self {
        Self {
            earlier: value.earlier,
            oversized_records: value.oversized_records,
            malformed_records: value.malformed_records,
            partial_records: value.partial_records,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireChildSessionHistory {
    pub version: u32,
    pub session_id: Option<String>,
    pub leaf_id: Option<String>,
    pub execution_leaf_id: Option<String>,
    pub task_entry_id: Option<String>,
    pub entries: Vec<Value>,
    pub truncated: WireChildHistoryTruncated,
    pub error: Option<String>,
}

impl From<&domain_subagents::ChildSessionHistory> for WireChildSessionHistory {
    fn from(value: &domain_subagents::ChildSessionHistory) -> Self {
        Self {
            version: value.version,
            session_id: value.session_id.clone(),
            leaf_id: value.leaf_id.clone(),
            execution_leaf_id: value.execution_leaf_id.clone(),
            task_entry_id: value.task_entry_id.clone(),
            entries: value.entries.clone(),
            truncated: (&value.truncated).into(),
            error: value.error.clone(),
        }
    }
}

impl From<WireChildSessionHistory> for domain_subagents::ChildSessionHistory {
    fn from(value: WireChildSessionHistory) -> Self {
        Self {
            locator: None,
            version: value.version,
            session_id: value.session_id,
            leaf_id: value.leaf_id,
            execution_leaf_id: value.execution_leaf_id,
            task_entry_id: value.task_entry_id,
            entries: value.entries,
            truncated: value.truncated.into(),
            error: value.error,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireInspectProducer {
    Capture,
    #[default]
    Plugin,
}

impl From<&domain_subagents::observation::InspectProducer> for WireInspectProducer {
    fn from(value: &domain_subagents::observation::InspectProducer) -> Self {
        match value {
            domain_subagents::observation::InspectProducer::Capture => Self::Capture,
            domain_subagents::observation::InspectProducer::Plugin => Self::Plugin,
        }
    }
}

impl From<domain_subagents::observation::InspectProducer> for WireInspectProducer {
    fn from(value: domain_subagents::observation::InspectProducer) -> Self {
        (&value).into()
    }
}

impl From<WireInspectProducer> for domain_subagents::observation::InspectProducer {
    fn from(value: WireInspectProducer) -> Self {
        match value {
            WireInspectProducer::Capture => Self::Capture,
            WireInspectProducer::Plugin => Self::Plugin,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationInspectReply {
    pub stream: Option<WireObservationStream>,
    pub history: Option<WireChildSessionHistory>,
    pub producer: Option<WireInspectProducer>,
    pub kind: String,
    pub version: u32,
    pub request_id: String,
    pub target: WireObservationTarget,
    pub revision: u64,
    pub node_kind: Option<WireObservationNodeKind>,
    pub label: Option<String>,
    pub status: Option<WireSubagentState>,
    pub execution_error: Option<String>,
    pub host_step: Option<WireSubagentHostStep>,
    pub task: Option<String>,
    pub messages: Vec<WireInspectionMessage>,
    pub transcript: Option<String>,
    pub final_output: Option<String>,
    pub fields: WireObservationFields,
    pub field_errors: Option<WireObservationFieldErrors>,
    pub truncated: WireObservationTruncated,
    pub error: Option<WireInspectionError>,
}

impl From<&domain_subagents::observation::ObservationInspectReply> for WireObservationInspectReply {
    fn from(value: &domain_subagents::observation::ObservationInspectReply) -> Self {
        Self {
            stream: value.stream.as_ref().map(Into::into),
            history: value.history.as_ref().map(Into::into),
            producer: value.producer.map(Into::into),
            kind: value.kind.clone(),
            version: value.version,
            request_id: value.request_id.clone(),
            target: (&value.target).into(),
            revision: value.revision,
            node_kind: value.node_kind.map(Into::into),
            label: value.label.clone(),
            status: value.status.map(Into::into),
            execution_error: value.execution_error.clone(),
            host_step: value.host_step.as_ref().map(Into::into),
            task: value.task.clone(),
            messages: value.messages.iter().map(Into::into).collect(),
            transcript: value.transcript.clone(),
            final_output: value.final_output.clone(),
            fields: (&value.fields).into(),
            field_errors: value.field_errors.as_ref().map(Into::into),
            truncated: (&value.truncated).into(),
            error: value.error.as_ref().map(Into::into),
        }
    }
}

impl From<WireObservationInspectReply> for domain_subagents::observation::ObservationInspectReply {
    fn from(value: WireObservationInspectReply) -> Self {
        Self {
            stream: value.stream.map(Into::into),
            history: value.history.map(Into::into),
            producer: value.producer.map(Into::into),
            kind: value.kind,
            version: value.version,
            request_id: value.request_id,
            target: value.target.into(),
            revision: value.revision,
            node_kind: value.node_kind.map(Into::into),
            label: value.label,
            status: value.status.map(Into::into),
            execution_error: value.execution_error,
            host_step: value.host_step.map(Into::into),
            task: value.task,
            messages: value.messages.into_iter().map(Into::into).collect(),
            transcript: value.transcript,
            final_output: value.final_output,
            fields: value.fields.into(),
            field_errors: value.field_errors.map(Into::into),
            truncated: value.truncated.into(),
            error: value.error.map(Into::into),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WireObservationInspection {
    pub history: Option<WireHistoryBatch>,
    pub reply: WireObservationInspectReply,
    pub source: String,
}

impl From<&domain_subagents::observation::ObservationInspection> for WireObservationInspection {
    fn from(value: &domain_subagents::observation::ObservationInspection) -> Self {
        Self {
            history: value.history.as_ref().map(Into::into),
            reply: (&value.reply).into(),
            source: value.source.clone(),
        }
    }
}

impl From<WireObservationInspection> for domain_subagents::observation::ObservationInspection {
    fn from(value: WireObservationInspection) -> Self {
        Self {
            history: value.history.map(Into::into),
            reply: value.reply.into(),
            source: value.source,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationInspectRequest {
    pub request_id: String,
    pub target: WireObservationTarget,
    pub limit: usize,
}

impl From<&domain_subagents::observation::ObservationInspectRequest>
    for WireObservationInspectRequest
{
    fn from(value: &domain_subagents::observation::ObservationInspectRequest) -> Self {
        Self {
            request_id: value.request_id.clone(),
            target: (&value.target).into(),
            limit: value.limit,
        }
    }
}

impl From<WireObservationInspectRequest>
    for domain_subagents::observation::ObservationInspectRequest
{
    fn from(value: WireObservationInspectRequest) -> Self {
        Self {
            request_id: value.request_id,
            target: value.target.into(),
            limit: value.limit,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationSteerRequest {
    pub request_id: String,
    pub target: WireObservationTarget,
    pub message: String,
    pub receipt_only: bool,
}

impl From<&domain_subagents::observation::ObservationSteerRequest> for WireObservationSteerRequest {
    fn from(value: &domain_subagents::observation::ObservationSteerRequest) -> Self {
        Self {
            request_id: value.request_id.clone(),
            target: (&value.target).into(),
            message: value.message.clone(),
            receipt_only: value.receipt_only,
        }
    }
}

impl From<WireObservationSteerRequest> for domain_subagents::observation::ObservationSteerRequest {
    fn from(value: WireObservationSteerRequest) -> Self {
        Self {
            request_id: value.request_id,
            target: value.target.into(),
            message: value.message,
            receipt_only: value.receipt_only,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireControlDeliveryState {
    Queued,
    Delivered,
    Refused,
    Unknown,
}

unit_enum_conversions!(
    WireControlDeliveryState,
    domain_subagents::observation::ControlDeliveryState,
    [Queued, Delivered, Refused, Unknown]
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireObservationControlReceipt {
    pub kind: String,
    pub version: u32,
    pub request_id: String,
    pub target: WireObservationTarget,
    pub state: WireControlDeliveryState,
    pub reason: Option<String>,
}

impl From<&domain_subagents::observation::ObservationControlReceipt>
    for WireObservationControlReceipt
{
    fn from(value: &domain_subagents::observation::ObservationControlReceipt) -> Self {
        Self {
            kind: value.kind.clone(),
            version: value.version,
            request_id: value.request_id.clone(),
            target: (&value.target).into(),
            state: value.state.into(),
            reason: value.reason.clone(),
        }
    }
}

impl From<WireObservationControlReceipt>
    for domain_subagents::observation::ObservationControlReceipt
{
    fn from(value: WireObservationControlReceipt) -> Self {
        Self {
            kind: value.kind,
            version: value.version,
            request_id: value.request_id,
            target: value.target.into(),
            state: value.state.into(),
            reason: value.reason,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireObservationSavedDetail {
    pub identity: WireObservationIdentity,
    pub task: Option<String>,
    pub task_truncated: bool,
    pub final_output: Option<String>,
    pub output_truncated: bool,
    pub source: String,
}

impl From<&domain_subagents::observation::ObservationSavedDetail> for WireObservationSavedDetail {
    fn from(value: &domain_subagents::observation::ObservationSavedDetail) -> Self {
        Self {
            identity: (&value.identity).into(),
            task: value.task.clone(),
            task_truncated: value.task_truncated,
            final_output: value.final_output.clone(),
            output_truncated: value.output_truncated,
            source: value.source.clone(),
        }
    }
}

impl From<WireObservationSavedDetail> for domain_subagents::observation::ObservationSavedDetail {
    fn from(value: WireObservationSavedDetail) -> Self {
        Self {
            identity: value.identity.into(),
            task: value.task,
            task_truncated: value.task_truncated,
            final_output: value.final_output,
            output_truncated: value.output_truncated,
            source: value.source,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WireRetainedObservation {
    pub snapshot: Option<WireObservationSnapshot>,
    pub inspections: VecDeque<WireObservationInspection>,
    pub control_receipts: VecDeque<WireObservationControlReceipt>,
    pub connected: bool,
    pub saved_details: Vec<WireObservationSavedDetail>,
    pub history_error: Option<String>,
}

impl From<&domain_subagents::observation::RetainedObservation> for WireRetainedObservation {
    fn from(value: &domain_subagents::observation::RetainedObservation) -> Self {
        Self {
            snapshot: value.snapshot.as_ref().map(Into::into),
            inspections: value.inspections.iter().map(Into::into).collect(),
            control_receipts: value.control_receipts.iter().map(Into::into).collect(),
            connected: value.connected,
            saved_details: value.saved_details.iter().map(Into::into).collect(),
            history_error: value.history_error.clone(),
        }
    }
}

impl From<&WireSessionLiveness> for domain_subagents::SessionLiveness {
    fn from(value: &WireSessionLiveness) -> Self {
        Self {
            active: value.active,
            subagents_registered: value.subagents_registered,
        }
    }
}

impl From<&WireRetainedObservation> for domain_subagents::observation::RetainedObservation {
    fn from(value: &WireRetainedObservation) -> Self {
        value.clone().into()
    }
}

impl From<WireRetainedObservation> for domain_subagents::observation::RetainedObservation {
    fn from(value: WireRetainedObservation) -> Self {
        let mut observation = Self::default();
        observation.snapshot = value.snapshot.map(Into::into);
        observation.inspections = value.inspections.into_iter().map(Into::into).collect();
        observation.control_receipts = value.control_receipts.into_iter().map(Into::into).collect();
        observation.connected = value.connected;
        observation.saved_details = value.saved_details.into_iter().map(Into::into).collect();
        observation.history_error = value.history_error;
        observation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subagent_snapshot_roundtrips_owned_values() {
        let snapshot = domain_subagents::SubagentSnapshot {
            kind: "subagents".into(),
            observation_companion: None,
            version: 3,
            generated_at: 12.5,
            caps: domain_subagents::SubagentCaps {
                max_runs: 4,
                max_children_per_node: 4,
                max_depth: 2,
                max_string_length: 1_024,
                max_serialized_bytes: 8_192,
            },
            omitted: domain_subagents::SubagentOmitted {
                runs: 0,
                children: 0,
                byte_limit_exceeded: false,
            },
            runs: Vec::new(),
        };
        let wire = WireSubagentSnapshot::from(&snapshot);
        let json = serde_json::to_value(&wire).unwrap();
        assert_eq!(json["generatedAt"], 12.5);
        assert_eq!(json["caps"]["maxDepth"], 2);
        let restored: domain_subagents::SubagentSnapshot = wire.into();
        assert_eq!(restored.version, 3);
    }

    #[test]
    fn inspect_request_keeps_flattened_identity() {
        let wire = WireObservationInspectRequest {
            request_id: "request-1".into(),
            target: WireObservationTarget {
                identity: WireObservationIdentity {
                    owner_session_uuid: "session-1".into(),
                    provider_id: "provider-1".into(),
                    run_id: "run-1".into(),
                    node_id: "node-1".into(),
                },
                epoch: "epoch-1".into(),
            },
            limit: 20,
        };
        let json = serde_json::to_value(&wire).unwrap();
        assert_eq!(json["requestId"], "request-1");
        assert_eq!(json["target"]["ownerSessionUuid"], "session-1");
        assert_eq!(json["target"]["epoch"], "epoch-1");
    }

    #[test]
    fn execution_owned_evidence_stays_off_the_wire() {
        let message = WireInspectionMessage {
            raw_message: None,
            tool_event: None,
            tool_call_id: None,
            content: None,
            phase: None,
            role: "assistant".into(),
            kind: WireInspectionMessageKind::Text,
            text: "hello".into(),
            name: None,
            is_error: None,
        };
        let json = serde_json::to_value(&message).unwrap();
        assert!(json.get("normalized").is_none());
    }
}
