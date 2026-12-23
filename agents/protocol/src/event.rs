//! Everything an implementation may report upward.
//!
//! The payload of a normal event is a [`octarium_domain::session::event::SessionEvent`]
//! plus correlated typed results. Decoding stays below this type; malformed
//! source text is retained only for the existing transcript diagnostic surface.

use std::fmt::{Display, Formatter};

use octarium_domain::{
    SessionId,
    session::{
        event::SessionEvent, history::SessionEntry, permission::PermissionRequest,
        queue::QueueState,
    },
};
use serde_json::Value;

use crate::{
    AgentResponse, Generation, Receipt, SessionSelection, observation::AgentObservation,
    response::CommandInventory,
};

/// One thing that happened, in product vocabulary.
#[derive(Clone, Debug, PartialEq)]
pub enum AgentEvent {
    /// A normalized session fact: messages, deltas, tools, queue, compaction,
    /// extension dialogs, subagent observations, liveness.
    Session(SessionEvent),
    /// Keep the large correlated result out of every streamed event's inline
    /// storage. The box transfers unchanged through Backend response routing.
    Response(Box<AgentResponse>),
    /// Complete session-discovered selection observation. This is not a command
    /// acknowledgement and cannot resolve a pending or uncertain mutation.
    SelectionChanged(Box<SessionSelection>),
    /// Full command replacement with an adapter-local revision. Not settings
    /// authority, a transcript entry, or proof that a command can execute.
    CommandsChanged(CommandInventory),
    /// A source-owned replacement of an already retained visible message.
    /// Exact entry/message identity and parent are unchanged; no cursor advance
    /// or permission to create an entry. Delivered before terminal exit evidence.
    HistoryEntryUpdated(Box<SessionEntry>),
    /// A continuation of a message imported by this attachment, observed before
    /// its first accepted history snapshot or input. Only the producer's load
    /// continuation path may emit this; an ordinary edit is never bootstrap
    /// authority. Exact replacement identity/parent constraints still apply.
    HistoryBootstrapEntryUpdated(Box<SessionEntry>),
    /// An accepted, known-unsent prompt crossed its actual dispatch boundary.
    /// The original adapter receipt identifies one occurrence, not its caption.
    PromptDispatched {
        receipt: Receipt,
    },
    /// Complete generation-local automatic-dispatch state; no transcript entry.
    QueueStateChanged(QueueState),
    PermissionRequested(PermissionRequest),
    /// Exact terminal permission evidence. Expiry is distinct from an explicit
    /// rejection/cancel so clients can give localized timeout feedback.
    PermissionSettled {
        request: String,
        timed_out: bool,
    },
    /// A source owner did not match its enclosing session. Never projected.
    ForeignSession,
    MalformedRecord {
        line: String,
        error: String,
    },
    /// A record the implementation does not model. Retained for diagnostics and
    /// future projection work; never silently reinterpreted.
    Unknown {
        origin: String,
        raw: Value,
    },
    /// The transport degraded without ending the session.
    Diagnostic(AgentDiagnostic),
    /// Opaque stderr-equivalent text. Displayed only in diagnostics surfaces.
    Stderr(String),
    /// The session's runtime is gone. The generation is finished; restart is a
    /// new start, never a resume of the same generation.
    Exited {
        code: Option<i32>,
    },
}

/// Agent- and protocol-neutral cause for a runtime ending or failing to start.
///
/// Distinct from both transport diagnostics and user-facing error copy, so
/// lifecycle recovery and telemetry make decisions without parsing error strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExitReason {
    ExplicitStop,
    SessionClosed,
    IdleRetirement,
    WorkspaceRelease,
    DaemonShutdown,
    ProcessExited,
    TransportClosed,
    ProtocolFailure,
    BackpressureExceeded,
    StartupFailed,
    StartupTimeout,
    AuthenticationRequired,
    PermissionLost,
    WorkerFailed,
    UnknownOutcome,
}

impl ExitReason {
    pub fn is_intentional_shutdown(self) -> bool {
        matches!(
            self,
            Self::ExplicitStop
                | Self::SessionClosed
                | Self::IdleRetirement
                | Self::WorkspaceRelease
                | Self::DaemonShutdown
        )
    }

    pub fn allows_automatic_recovery(self) -> bool {
        matches!(
            self,
            Self::ProcessExited | Self::TransportClosed | Self::StartupTimeout
        )
    }

    pub fn requires_user_action(self) -> bool {
        matches!(
            self,
            Self::AuthenticationRequired | Self::PermissionLost | Self::ProtocolFailure
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ExplicitStop => "explicit_stop",
            Self::SessionClosed => "session_closed",
            Self::IdleRetirement => "idle_retirement",
            Self::WorkspaceRelease => "workspace_release",
            Self::DaemonShutdown => "daemon_shutdown",
            Self::ProcessExited => "process_exited",
            Self::TransportClosed => "transport_closed",
            Self::ProtocolFailure => "protocol_failure",
            Self::BackpressureExceeded => "backpressure_exceeded",
            Self::StartupFailed => "startup_failed",
            Self::StartupTimeout => "startup_timeout",
            Self::AuthenticationRequired => "authentication_required",
            Self::PermissionLost => "permission_lost",
            Self::WorkerFailed => "worker_failed",
            Self::UnknownOutcome => "unknown_outcome",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentDiagnostic {
    /// A frame could not be decoded. Decoding continues with the next frame.
    MalformedFrame { detail: String },
    /// The stream ended mid-frame. Already-decoded frames stay valid.
    TruncatedTail,
    /// Unsent or dropped output; `count` is a lower bound when unknown.
    DroppedOutput { count: u64 },
    /// A forward-compatibility notice from the implementation.
    Advisory { code: String, detail: String },
}

impl Display for AgentDiagnostic {
    /// User-visible diagnostic text, never the Rust enum debug shape.
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MalformedFrame { detail } => write!(f, "Malformed agent frame: {detail}"),
            Self::TruncatedTail => f.write_str("Agent output ended mid-frame"),
            Self::DroppedOutput { count } => {
                write!(f, "Dropped {count} agent output event(s)")
            }
            Self::Advisory { code, detail } if detail.trim().is_empty() => {
                write!(f, "Agent advisory: {code}")
            }
            Self::Advisory { detail, .. } => f.write_str(detail),
        }
    }
}

/// One event bound to the exact start and immutable producer identity.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentEnvelope {
    pub session_id: SessionId,
    pub generation: Generation,
    pub observation: AgentObservation,
    pub kind: AgentEvent,
}

impl AgentEnvelope {
    pub fn is_history_response(
        &self,
        session: &SessionId,
        generation: Generation,
        request: &str,
    ) -> bool {
        self.session_id == *session
            && self.generation == generation
            && matches!(&self.kind, AgentEvent::Response(reply)
                if reply.command == Some(crate::SessionOperation::ReadHistory)
                    && reply.id.as_deref() == Some(request))
    }
}
