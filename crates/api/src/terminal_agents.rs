//! Semantic observations for managed terminal processes. ANSI output is never evidence here.
use std::sync::Arc;

use octarium_domain::workspace::{TerminalAgentKind, WorkspaceTerminalId};

use crate::identity::{ServiceId, WorkspaceKey};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TerminalAgentRunId {
    pub service: ServiceId,
    pub terminal: WorkspaceTerminalId,
    pub generation: u64,
}

impl TerminalAgentRunId {
    pub fn new(service: ServiceId, terminal: WorkspaceTerminalId, generation: u64) -> Self {
        Self {
            service,
            terminal,
            generation,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalAgentLifecycle {
    Starting,
    Alive,
    Stopping,
    Exited,
    StartFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalAgentWork {
    Unknown,
    Ready,
    Working,
    WaitingForInput,
    WaitingForPermission,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalAgentCoverage {
    Healthy,
    Partial,
    Disconnected,
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalAgentTurn {
    Unknown,
    InProgress,
    Ended,
    Failed,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TerminalAgentSnapshot {
    pub run: TerminalAgentRunId,
    pub workspace: WorkspaceKey,
    pub kind: TerminalAgentKind,
    pub lifecycle: TerminalAgentLifecycle,
    pub work: TerminalAgentWork,
    pub coverage: TerminalAgentCoverage,
    pub last_turn: TerminalAgentTurn,
    pub revision: u64,
    pub exit_code: Option<u32>,
    /// Native display metadata only; never an execution or resume identity.
    pub session_name: Option<String>,
    /// Adapter-owned exact native resume locator, never a display name or Last.
    pub resume_locator: Option<String>,
    /// False until a native selection (including an explicit clear) was observed.
    pub resume_observed: bool,
}

impl TerminalAgentSnapshot {
    pub fn starting(
        run: TerminalAgentRunId,
        workspace: WorkspaceKey,
        kind: TerminalAgentKind,
    ) -> Self {
        Self {
            run,
            workspace,
            kind,
            lifecycle: TerminalAgentLifecycle::Starting,
            work: TerminalAgentWork::Unknown,
            coverage: TerminalAgentCoverage::Disconnected,
            last_turn: TerminalAgentTurn::Unknown,
            revision: 0,
            exit_code: None,
            session_name: None,
            resume_locator: None,
            resume_observed: false,
        }
    }
}

pub type TerminalAgentStates = Vec<Arc<TerminalAgentSnapshot>>;

/// Adapters report evidence, not guesses from terminal output or elapsed silence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalAgentObservation {
    Started,
    StartFailed,
    /// Native selection changed, without evidence of readiness or a turn outcome.
    SessionSelected,
    /// Replaces the selected native session's display name, including a clear.
    /// This is independent of activity, coverage and last-turn evidence.
    SessionName {
        name: Option<String>,
    },
    /// Replaces or clears the selected session's exact adapter-owned locator.
    ResumeLocator {
        locator: Option<String>,
    },
    Connected {
        complete: bool,
    },
    /// Native current-state evidence that no work is active. Unlike a turn
    /// completion this does not invent a last-turn outcome at startup.
    Idle,
    /// Complete current activity and pending waits, suitable for resynchronizing
    /// after an observer gap. Transport connection alone is not such evidence.
    State {
        working: bool,
        input: Vec<String>,
        permission: Vec<String>,
        last_turn: TerminalAgentTurn,
    },
    Working,
    WaitingForInput {
        request: String,
    },
    WaitingForPermission {
        request: String,
    },
    RequestResolved {
        request: String,
    },
    /// A source with an authoritative idle transition (not a pre-stop hook).
    Ready {
        turn: TerminalAgentTurn,
    },
    /// A pre-stop hook may be blocked by another hook. It cannot prove readiness.
    StopAttempt,
    /// The native session ended; its last turn can no longer be in progress.
    SessionEnded,
    Interrupted,
    Lost,
    Unsupported,
    Stopping,
    Exited {
        code: Option<u32>,
    },
}
