use std::{
    ops::{Deref, DerefMut},
    sync::Arc,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{message::ContentBlock, tool::ToolPresentation};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DetachedActivityKind {
    BackgroundTask,
    Subagent,
}

impl DetachedActivityKind {
    pub fn key_prefix(&self) -> &'static str {
        match self {
            Self::BackgroundTask => "background-task",
            Self::Subagent => "subagent",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::BackgroundTask => "Background task",
            Self::Subagent => "Subagent",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DetachedActivityState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DetachedActivitySnapshot {
    pub kind: DetachedActivityKind,
    pub external_id: String,
    pub label: String,
    pub state: DetachedActivityState,
    pub source_tool_call_id: Option<String>,
    pub output_path: Option<String>,
    pub error: Option<String>,
    pub details: Value,
}

impl DetachedActivitySnapshot {
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind.key_prefix(), self.external_id)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolActivityProjection {
    pub snapshots: Vec<DetachedActivitySnapshot>,
    pub replaces_tool_activity: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivityState {
    Queued,
    Running,
    WaitingForInput,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivityKind {
    Tool,
    BackgroundTask,
    Subagent,
    Retry,
    Compaction,
    Bash,
}

impl ActivityKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Tool => "Tool",
            Self::BackgroundTask => "Background task",
            Self::Subagent => "Subagent",
            Self::Retry => "Retry",
            Self::Compaction => "Compaction",
            Self::Bash => "Bash",
        }
    }
}

/// Shared observation version. Updating one activity isolates its payload from
/// older snapshots without copying all other activities' output.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ActivityItem(Arc<ActivityData>);

impl PartialEq for ActivityItem {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ActivityData {
    pub id: String,
    pub label: String,
    pub kind: ActivityKind,
    pub state: ActivityState,
    pub external_id: Option<String>,
    pub source_tool_call_id: Option<String>,
    pub latest: Option<Value>,
    /// Immutable ToolStart evidence. Its shared allocation identifies one start,
    /// even when a producer reuses the ID, name and arguments of an older call.
    pub invocation_args: Option<Arc<Value>>,
    /// Conversation-local ToolStart observation order, not producer chronology
    /// or a canonical timeline position. Absent for history-only activities.
    pub start_sequence: Option<u64>,
    pub history_derived: bool,
    /// Producer-reported tool execution only; not the local observation interval
    /// or the lifetime of any detached task launched by this invocation.
    #[serde(
        rename = "execution_duration_ms",
        with = "crate::clock::optional_elapsed_ms"
    )]
    pub execution_duration: Option<Duration>,
    pub presentation: Option<ToolPresentation>,
    pub output: Option<Vec<ContentBlock>>,
    pub output_final: bool,
    /// The invocation returned, but its native process is still observed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_process_exit: bool,
}

impl ActivityItem {
    pub fn new(
        id: String,
        label: String,
        kind: ActivityKind,
        state: ActivityState,
        latest: Option<Value>,
    ) -> Self {
        Self(Arc::new(ActivityData {
            id,
            label,
            kind,
            state,
            latest,
            invocation_args: None,
            start_sequence: None,
            external_id: None,
            source_tool_call_id: None,
            history_derived: false,
            execution_duration: None,
            presentation: None,
            output: None,
            output_final: false,
            awaiting_process_exit: false,
        }))
    }
}
impl Deref for ActivityItem {
    type Target = ActivityData;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl DerefMut for ActivityItem {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

/// Timing provenance is explicit: local observations and producer-reported
/// tool execution intervals must not be conflated. No timestamp subtraction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActivityTiming {
    Running {
        started_at: Instant,
    },
    /// Completed Backend-local start/end reception interval.
    Completed {
        elapsed: Duration,
    },
    /// Completed producer-reported tool execution interval, including saved data.
    Reported {
        elapsed: Duration,
    },
}

/// A tool-call timing sidecar. Detached activity lifetimes are independent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedToolTiming {
    pub tool_name: String,
    pub timing: ActivityTiming,
}
