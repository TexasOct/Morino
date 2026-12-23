use std::fmt;

use octarium_domain::SessionId;

/// Current process ownership for one session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeStatus {
    NotRunning,
    Running { generation: u64 },
    Stopping { generation: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeStartError {
    Stopping {
        session_id: SessionId,
        generation: u64,
    },
    Capacity {
        capacity: usize,
    },
}

impl fmt::Display for RuntimeStartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopping {
                session_id,
                generation,
            } => write!(
                f,
                "session {session_id} is still stopping generation {generation}; Pi exit or event delivery is pending (poll to drain a full event queue)"
            ),
            Self::Capacity { capacity } => write!(
                f,
                "Pi runtime capacity ({capacity}) is full; poll or release completed sessions"
            ),
        }
    }
}

impl std::error::Error for RuntimeStartError {}

/// How one runtime process finished.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeStopResult {
    /// Pi disposed its runtime and exited inside the graceful window.
    Stopped { code: Option<i32> },
    /// Pi outlived the graceful window and was killed.
    Forced { code: Option<i32> },
    /// The worker did not report exit before both bounded waits elapsed.
    TimedOut,
    /// No runtime was registered for the session.
    NotRunning,
}

/// Outcome of one bounded per-session shutdown attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeStopOutcome {
    Stopped {
        session_id: SessionId,
        generation: u64,
        code: Option<i32>,
    },
    Forced {
        session_id: SessionId,
        generation: u64,
        code: Option<i32>,
    },
    TimedOut {
        session_id: SessionId,
        generation: u64,
    },
    /// No runtime was registered for the session.
    NotRunning { session_id: SessionId },
}

impl RuntimeStopOutcome {
    /// Session this outcome belongs to.
    pub fn session_id(&self) -> &SessionId {
        match self {
            Self::Stopped { session_id, .. }
            | Self::Forced { session_id, .. }
            | Self::TimedOut { session_id, .. }
            | Self::NotRunning { session_id } => session_id,
        }
    }

    /// Process generation that was stopped, when one was running.
    pub fn generation(&self) -> Option<u64> {
        match self {
            Self::Stopped { generation, .. }
            | Self::Forced { generation, .. }
            | Self::TimedOut { generation, .. } => Some(*generation),
            Self::NotRunning { .. } => None,
        }
    }

    /// Category of the stop attempt, without the session identity.
    pub fn result(&self) -> RuntimeStopResult {
        match self {
            Self::Stopped { code, .. } => RuntimeStopResult::Stopped { code: *code },
            Self::Forced { code, .. } => RuntimeStopResult::Forced { code: *code },
            Self::TimedOut { .. } => RuntimeStopResult::TimedOut,
            Self::NotRunning { .. } => RuntimeStopResult::NotRunning,
        }
    }

    /// True when the process had to be killed after the graceful window lapsed.
    pub fn is_forced(&self) -> bool {
        matches!(self, Self::Forced { .. })
    }
}

impl fmt::Display for RuntimeStopOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Stopped { session_id, .. } => write!(f, "session {session_id} stopped"),
            Self::Forced { session_id, .. } => {
                write!(
                    f,
                    "session {session_id} was killed after the graceful window"
                )
            }
            Self::TimedOut { session_id, .. } => {
                write!(
                    f,
                    "session {session_id} did not stop within the bounded window"
                )
            }
            Self::NotRunning { session_id } => {
                write!(f, "session {session_id} has no running Pi process")
            }
        }
    }
}

/// Startup phase metadata with unchanged original error presentation.
#[derive(Debug)]
pub struct RuntimeStartPhaseError {
    pub phase: &'static str,
    pub reason: &'static str,
    error: anyhow::Error,
}
impl RuntimeStartPhaseError {
    pub(crate) fn wrap(
        error: anyhow::Error,
        phase: &'static str,
        reason: &'static str,
    ) -> anyhow::Error {
        anyhow::Error::new(Self {
            phase,
            reason,
            error,
        })
    }
}
impl fmt::Display for RuntimeStartPhaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.error, f)
    }
}
impl std::error::Error for RuntimeStartPhaseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.error.as_ref())
    }
}
