//! Refusals, in terms the product can act on.
//!
//! Implementations translate their own failures into these. Nothing here
//! carries a wire error string as the primary signal; unstructured detail is
//! explicitly labelled `detail`/`message` and never parsed.

use std::{
    error::Error,
    fmt::{Display, Formatter},
};

use octarium_domain::SessionId;

use crate::{Capability, Generation};

/// Startup did not produce an adoptable generation. Partial physical producers
/// may still require shutdown; a Running status after error is not adoption.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentStartError {
    /// A previous generation is still shutting down for this session.
    Stopping {
        session_id: SessionId,
        generation: Generation,
    },
    /// The agent's concurrency limit is reached.
    Capacity { capacity: usize },
    /// The agent cannot run in this environment right now.
    Unavailable {
        reason: String,
        hint: Option<String>,
    },
    /// The resume handle is unusable (missing, corrupt, foreign).
    InvalidResume { detail: String },
    /// The process/transport failed to come up.
    Transport {
        detail: String,
        phase: &'static str,
        reason: &'static str,
    },
}

impl AgentStartError {
    pub fn session(&self) -> Option<&SessionId> {
        match self {
            Self::Stopping { session_id, .. } => Some(session_id),
            _ => None,
        }
    }
}

/// An intent was refused after (or instead of) transport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentCommandError {
    NotRunning {
        session_id: SessionId,
    },
    /// Shutdown is in progress; the old generation accepts nothing.
    Stopping {
        session_id: SessionId,
    },
    /// The bounded command queue is full; the intent was not accepted.
    Backpressure {
        session_id: SessionId,
        capacity: usize,
    },
    /// The runtime died; the session must be restarted.
    Disconnected {
        session_id: SessionId,
    },
    /// The agent does not implement the capability this intent needs.
    /// Declaring a capability without implementing it is the defect this
    /// variant makes observable.
    Unsupported {
        capability: Capability,
    },
    /// The agent understood the intent and refused it.
    Rejected {
        code: Option<String>,
        message: String,
    },
    /// The intent was structurally invalid for this agent.
    InvalidCommand,
}

impl AgentCommandError {
    pub fn session(&self) -> Option<&SessionId> {
        match self {
            Self::NotRunning { session_id }
            | Self::Stopping { session_id }
            | Self::Backpressure { session_id, .. }
            | Self::Disconnected { session_id } => Some(session_id),
            Self::Unsupported { .. } | Self::Rejected { .. } | Self::InvalidCommand => None,
        }
    }
}

/// A read-only catalog operation failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentCatalogError {
    /// The agent cannot be inspected in this environment.
    Unavailable {
        reason: String,
        hint: Option<String>,
    },
    /// The implementation does not expose this catalogue at all.
    Unsupported,
    /// The history ownership registry could not be sampled without waiting.
    RegistryBusy,
    /// The source uses a format this read-only operation cannot consume.
    UnsupportedFormat { detail: String },
    /// Reading failed (permissions, disappearing directory, transport).
    Io { detail: String },
    /// The exact native source is absent in a completely readable parent.
    /// Discovery omissions, inaccessible roots and transient I/O are not proof.
    SourceMissing { detail: String },
    /// The source belongs to a different authority.
    Denied { detail: String },
    /// The source exists but its contents are not usable.
    Corrupt { detail: String },
    /// More than one native source can satisfy the requested identity.
    Conflict { detail: String },
}

/// Result of one bounded shutdown attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentStopOutcome {
    /// Exited inside the graceful window.
    Stopped {
        session_id: SessionId,
        generation: Generation,
        code: Option<i32>,
    },
    /// Outlived the graceful window and was terminated.
    Forced {
        session_id: SessionId,
        generation: Generation,
        code: Option<i32>,
    },
    /// Neither wait observed exit.
    TimedOut {
        session_id: SessionId,
        generation: Generation,
    },
    /// Nothing was running for this session.
    NotRunning { session_id: SessionId },
}

impl AgentStopOutcome {
    pub fn session(&self) -> &SessionId {
        match self {
            Self::Stopped { session_id, .. }
            | Self::Forced { session_id, .. }
            | Self::TimedOut { session_id, .. }
            | Self::NotRunning { session_id } => session_id,
        }
    }

    pub fn is_terminal(&self) -> bool {
        !matches!(self, Self::TimedOut { .. })
    }
}

impl Display for AgentStartError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Transport { detail, .. } => f.write_str(detail),
            other => write!(f, "{other:?}"),
        }
    }
}
impl Error for AgentStartError {}
impl Display for AgentCommandError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl Error for AgentCommandError {}
impl AgentStopOutcome {
    pub fn session_id(&self) -> &SessionId {
        self.session()
    }
}

impl Display for AgentCatalogError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io { detail }
            | Self::SourceMissing { detail }
            | Self::Conflict { detail }
            | Self::Corrupt { detail }
            | Self::Denied { detail }
            | Self::UnsupportedFormat { detail } => f.write_str(detail),
            Self::Unavailable { reason, .. } => f.write_str(reason),
            Self::Unsupported => f.write_str("catalog operation is unsupported"),
            Self::RegistryBusy => f.write_str("history ownership registry is busy"),
        }
    }
}
impl Error for AgentCatalogError {}
