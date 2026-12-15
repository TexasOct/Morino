//! Daemon-owned logging lifecycle and bounded event vocabulary.
//!
//! The daemon owns one [`LoggingGuard`] for the process lifetime. After startup
//! one cloneable [`Logger`] handle is installed in a process-wide [`OnceLock`];
//! worker code reads it through [`logger`] and emits only the static schemas in
//! [`INVENTORY`]. Raw errors, paths, credentials and protocol payloads stay out
//! of the durable sinks.

use std::{sync::OnceLock, time::Duration};

use octarium_logging::{
    BuildInfo, Compilation, EventSpec, FieldKind, FieldSpec, InitError, Level, LogContext, Logger,
    LoggingGuard, LoggingOptions, ProcessRole, start as start_logging,
};
use octarium_protocol::{OutputErrorCode, RefusalReason};
use octarium_transport::{HandshakeError, TransportError};

const TARGET: &str = "octarium::daemon";
const SHUTDOWN_BUDGET: Duration = Duration::from_millis(500);

pub(crate) mod subscription;

static LOGGER: OnceLock<Logger> = OnceLock::new();

pub(crate) static DAEMON_STARTED: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "daemon.start.completed",
    "Daemon started",
    &[
        FieldSpec::new("protocol_version", FieldKind::Unsigned),
        FieldSpec::new("wire_schema_min", FieldKind::Unsigned),
        FieldSpec::new("wire_schema_max", FieldKind::Unsigned),
        FieldSpec::new("connection_capacity", FieldKind::Unsigned),
    ],
);
pub(crate) static DAEMON_LISTENING: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "daemon.listen.started",
    "Daemon listening",
    &[FieldSpec::new("protocol_version", FieldKind::Unsigned)],
);
pub(crate) static DAEMON_SHUTDOWN_STARTED: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "daemon.shutdown.started",
    "Daemon shutdown requested",
    &[],
);
pub(crate) static DAEMON_START_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Error,
    "daemon.start.failed",
    "Daemon startup failed",
    &[FieldSpec::new(
        "stage",
        FieldKind::Label(&[
            "store_lock",
            "backend_open",
            "backend_identity",
            "socket_directory",
            "token",
            "socket_bind",
            "socket_permissions",
            "socket_nonblocking",
        ]),
    )],
);
pub(crate) static DAEMON_ACCEPT_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Error,
    "daemon.accept.failed",
    "Daemon accept failed",
    &[FieldSpec::new("reason", FieldKind::Label(&["io"]))],
);
pub(crate) static DAEMON_STOPPED: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "daemon.shutdown.completed",
    "Daemon stopped",
    &[FieldSpec::new("duration_ms", FieldKind::Unsigned)],
);
pub(crate) static DAEMON_SHUTDOWN_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Error,
    "daemon.shutdown.failed",
    "Daemon shutdown failed",
    &[],
);
pub(crate) static CLIENT_CONNECTED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "daemon.client.connected",
    "Client connected",
    &[FieldSpec::new(
        "lane",
        FieldKind::Label(&["business", "pty_output"]),
    )],
);
pub(crate) static CLIENT_DISCONNECTED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "daemon.client.disconnected",
    "Client disconnected",
    &[
        FieldSpec::new("lane", FieldKind::Label(&["business", "pty_output"])),
        FieldSpec::new(
            "reason",
            FieldKind::Label(&[
                "peer_stopped_reading",
                "serialize_result",
                "encode_result",
                "writer_gone",
                "end_of_stream",
                "subscription_loss",
                "resync_barrier",
            ]),
        ),
    ],
);
pub(crate) static CLIENT_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "daemon.client.failed",
    "Client connection failed",
    &[
        FieldSpec::new("lane", FieldKind::Label(&["business", "pty_output"])),
        FieldSpec::new(
            "reason",
            FieldKind::Label(&[
                "setup",
                "output",
                "peer_stopped_reading",
                "serialize_result",
                "encode_result",
                "writer_gone",
                "subscription_loss",
                "resync_barrier",
                "read_transport",
                "write_transport",
                "protocol",
            ]),
        ),
        FieldSpec::new(
            "transport",
            FieldKind::Label(&[
                "none",
                "closed",
                "backpressure",
                "io",
                "timeout",
                "write_timeout",
            ]),
        ),
        FieldSpec::new("written_bytes", FieldKind::Unsigned),
        FieldSpec::new("frame_bytes", FieldKind::Unsigned),
        FieldSpec::new(
            "frame_kind",
            FieldKind::Label(&[
                "none",
                "result",
                "event",
                "resync",
                "pong",
                "chunk",
                "history_data",
                "other",
            ]),
        ),
        FieldSpec::new("queued_bytes", FieldKind::Unsigned),
        FieldSpec::new("write_wait_ms", FieldKind::Unsigned),
    ],
);
static HEARTBEAT_DELAYED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "daemon.client.heartbeat_delayed",
    "Pong could not enter the connection writer queue",
    &[FieldSpec::new(
        "reason",
        FieldKind::Label(&["control_admission"]),
    )],
)
.with_advisory_limit();

pub(crate) static CLIENT_REFUSED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "daemon.client.refused",
    "Client connection refused",
    &[
        FieldSpec::new("lane", FieldKind::Label(&["business", "pty_output"])),
        FieldSpec::new(
            "reason",
            FieldKind::Label(&[
                "capacity",
                "unauthorized",
                "expired",
                "revoked",
                "invalid_cursor",
                "invalid_message",
                "resource_limit",
                "stopping",
            ]),
        ),
        FieldSpec::new("active", FieldKind::Unsigned),
        FieldSpec::new("limit", FieldKind::Unsigned),
    ],
);
pub(crate) static HANDSHAKE_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "daemon.client.handshake_failed",
    "Client handshake failed",
    &[
        FieldSpec::new(
            "reason",
            FieldKind::Label(&[
                "timeout",
                "write_timeout",
                "closed",
                "backpressure",
                "io",
                "protocol",
                "unexpected_frame",
                "version_mismatch",
                "unauthorized",
                "busy",
                "shutting_down",
                "invalid_request",
            ]),
        ),
        FieldSpec::new("written_bytes", FieldKind::Unsigned),
        FieldSpec::new("frame_bytes", FieldKind::Unsigned),
    ],
)
.with_advisory_limit();

static HISTORY_QUERY: EventSpec = EventSpec::new(
    "octarium::daemon::history",
    Level::Info,
    "daemon.history.query",
    "History query dispatched by the daemon",
    &[
        FieldSpec::new("request_sequence", FieldKind::Unsigned),
        FieldSpec::new("backend_sequence", FieldKind::Unsigned),
        FieldSpec::new(
            "stage",
            FieldKind::Label(&[
                "decode",
                "schema",
                "workspace",
                "admit",
                "await",
                "encode",
                "complete",
            ]),
        ),
        FieldSpec::new(
            "error_code",
            FieldKind::Label(&[
                "none",
                "cancelled",
                "invalid_input",
                "unsupported",
                "not_found",
                "denied",
                "closed",
                "busy",
                "queue_full",
                "backpressure",
                "oversized",
                "read_failed",
                "stale_revision",
                "stale_service",
                "deadline_exceeded",
                "worker_failed",
                "encode_failed",
                "other",
            ]),
        ),
        FieldSpec::new("duration_ms", FieldKind::Unsigned),
    ],
);

pub(crate) fn history_query(
    sequence: u64,
    backend_sequence: Option<u64>,
    stage: &'static str,
    outcome: Option<&octarium_protocol::Outcome>,
    duration: Duration,
) {
    let Some(logger) = logger() else { return };
    use octarium_protocol::Outcome;
    let error_code = match outcome {
        None | Some(Outcome::Completed { .. }) => "none",
        Some(Outcome::Cancelled) => "cancelled",
        Some(Outcome::Failed { error }) => match error.code.as_str() {
            code @ ("invalid_input" | "unsupported" | "not_found" | "denied" | "closed"
            | "busy" | "queue_full" | "backpressure" | "oversized" | "read_failed"
            | "stale_revision" | "stale_service" | "deadline_exceeded"
            | "worker_failed" | "encode_failed") => code,
            _ => "other",
        },
        Some(Outcome::Unknown { .. }) => "other",
    };
    logger.emit(&HISTORY_QUERY, &LogContext::new(), |fields| {
        fields
            .unsigned("request_sequence", sequence)
            .label(
                "stage",
                if error_code == "none" {
                    "complete"
                } else {
                    stage
                },
            )
            .label("error_code", error_code)
            .unsigned("duration_ms", duration.as_millis() as u64);
        if let Some(sequence) = backend_sequence {
            fields.unsigned("backend_sequence", sequence);
        }
    });
}

static HISTORY_DELIVERY: EventSpec = EventSpec::new(
    "octarium::daemon::history",
    Level::Info,
    "daemon.history.delivery",
    "History reply framing and queue result",
    &[
        FieldSpec::new("request_sequence", FieldKind::Unsigned),
        FieldSpec::new("status", FieldKind::Label(&["queued", "failed"])),
        FieldSpec::new("queued_payload_bytes", FieldKind::Unsigned),
        FieldSpec::new("duration_ms", FieldKind::Unsigned),
    ],
);

pub(crate) fn history_delivery(sequence: u64, sent: bool, bytes: u64, duration: Duration) {
    let Some(logger) = logger() else { return };
    logger.emit(&HISTORY_DELIVERY, &LogContext::new(), |fields| {
        fields
            .unsigned("request_sequence", sequence)
            .label("status", if sent { "queued" } else { "failed" })
            .unsigned("queued_payload_bytes", bytes)
            .unsigned("duration_ms", duration.as_millis() as u64);
    });
}

pub(crate) static INVENTORY: &[&EventSpec] = &[
    &HISTORY_QUERY,
    &HISTORY_DELIVERY,
    &DAEMON_STARTED,
    &DAEMON_LISTENING,
    &DAEMON_SHUTDOWN_STARTED,
    &DAEMON_STOPPED,
    &DAEMON_SHUTDOWN_FAILED,
    &DAEMON_START_FAILED,
    &DAEMON_ACCEPT_FAILED,
    &CLIENT_CONNECTED,
    &CLIENT_DISCONNECTED,
    &CLIENT_FAILED,
    &HEARTBEAT_DELAYED,
    &CLIENT_REFUSED,
    &HANDSHAKE_FAILED,
];

/// Starts the daemon's file-backed logging instance.
///
/// `OCTARIUM_LOG_DIR` keeps authority when set. Otherwise the daemon writes
/// under `UserPaths::logs()` (`$HOME/.octarium/logs`) so its durable records
/// share the application's lifecycle root rather than the platform log folder.
pub(crate) fn start() -> Result<LoggingGuard, InitError> {
    start_with(options())
}

fn start_with(options: LoggingOptions) -> Result<LoggingGuard, InitError> {
    debug_assert!(inventories_are_valid());
    start_logging(options)
}

fn inventories_are_valid() -> bool {
    let combined = INVENTORY
        .iter()
        .copied()
        .chain(subscription::INVENTORY.iter().copied())
        .collect::<Vec<_>>();
    octarium_logging::validate_inventory(&combined).is_ok()
}

fn options() -> LoggingOptions {
    let build = BuildInfo::new(env!("CARGO_PKG_VERSION"))
        .map(|build| {
            build.with_compilation(if cfg!(debug_assertions) {
                Compilation::Debug
            } else {
                Compilation::Release
            })
        })
        .unwrap_or_default();
    let mut options = LoggingOptions::from_environment()
        .with_process_role(ProcessRole::Daemon)
        .with_build(build);
    if std::env::var_os("OCTARIUM_LOG_DIR").is_none() {
        let directory = octarium_paths::UserPaths::discover().logs();
        if let Ok(selected) = options.clone().with_directory(directory) {
            options = selected;
        }
    }
    options
}

pub(crate) fn shutdown(guard: LoggingGuard) {
    let _ = guard.shutdown(SHUTDOWN_BUDGET);
}

pub(crate) fn install(logger: Logger) {
    let _ = LOGGER.set(logger);
}

pub(crate) fn logger() -> Option<&'static Logger> {
    LOGGER.get()
}

pub(crate) fn started(
    protocol_version: u16,
    wire_schema_min: u32,
    wire_schema_max: u32,
    connection_capacity: usize,
) {
    emit(&DAEMON_STARTED, |fields| {
        fields
            .unsigned("protocol_version", u64::from(protocol_version))
            .unsigned("wire_schema_min", u64::from(wire_schema_min))
            .unsigned("wire_schema_max", u64::from(wire_schema_max))
            .unsigned("connection_capacity", connection_capacity as u64);
    });
}

pub(crate) fn listening(protocol_version: u16) {
    emit(&DAEMON_LISTENING, |fields| {
        fields.unsigned("protocol_version", u64::from(protocol_version));
    });
}

pub(crate) fn start_failed(stage: &'static str) {
    emit(&DAEMON_START_FAILED, |fields| {
        fields.label("stage", stage);
    });
}

pub(crate) fn accept_failed() {
    emit(&DAEMON_ACCEPT_FAILED, |fields| {
        fields.label("reason", "io");
    });
}

pub(crate) fn shutdown_started() {
    emit(&DAEMON_SHUTDOWN_STARTED, |_| {});
}

pub(crate) fn stopped(duration: Duration) {
    emit(&DAEMON_STOPPED, |fields| {
        fields.unsigned(
            "duration_ms",
            duration.as_millis().min(u64::MAX as u128) as u64,
        );
    });
}

pub(crate) fn shutdown_failed() {
    emit(&DAEMON_SHUTDOWN_FAILED, |_| {});
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Lane {
    Business,
    PtyOutput,
}

impl Lane {
    const fn label(self) -> &'static str {
        match self {
            Self::Business => "business",
            Self::PtyOutput => "pty_output",
        }
    }
}

pub(crate) fn client_connected(lane: Lane) {
    emit(&CLIENT_CONNECTED, |fields| {
        fields.label("lane", lane.label());
    });
}

pub(crate) fn client_disconnected(lane: Lane, reason: &'static str) {
    emit(&CLIENT_DISCONNECTED, |fields| {
        fields.label("lane", lane.label()).label("reason", reason);
    });
}

pub(crate) fn connection_failed(lane: Lane, reason: &'static str, error: Option<&TransportError>) {
    connection_failed_with_write(lane, reason, error, "none", 0, std::time::Duration::ZERO);
}

/// A failed business write also records what was in flight and how much queued
/// work was behind it. `written_bytes = 0` alone cannot distinguish a slow
/// consumer from a writer that never reached the socket.
pub(crate) fn connection_failed_with_write(
    lane: Lane,
    reason: &'static str,
    error: Option<&TransportError>,
    frame_kind: &'static str,
    queued_bytes: u64,
    write_wait: std::time::Duration,
) {
    emit(&CLIENT_FAILED, |fields| {
        fields
            .label("lane", lane.label())
            .label("reason", reason)
            .label("transport", error.map(transport_reason).unwrap_or("none"))
            .label("frame_kind", frame_kind)
            .unsigned("queued_bytes", queued_bytes)
            .unsigned(
                "write_wait_ms",
                write_wait.as_millis().min(u64::MAX as u128) as u64,
            );
        write_progress(fields, error);
    });
}

pub(crate) fn heartbeat_delayed() {
    emit(&HEARTBEAT_DELAYED, |fields| {
        fields.label("reason", "control_admission");
    });
}

pub(crate) fn connection_refused(active: usize, limit: usize) {
    emit(&CLIENT_REFUSED, |fields| {
        fields
            .label("lane", Lane::Business.label())
            .label("reason", "capacity")
            .unsigned("active", active as u64)
            .unsigned("limit", limit as u64);
    });
}

pub(crate) fn handshake_failed(error: &HandshakeError) {
    if let HandshakeError::Transport(error) = error {
        transport_failed(error);
        return;
    }
    let reason = handshake_reason(error);
    emit(&HANDSHAKE_FAILED, |fields| {
        fields.label("reason", reason);
    });
}

pub(crate) fn first_frame_timed_out() {
    emit(&HANDSHAKE_FAILED, |fields| {
        fields.label("reason", "timeout");
    });
}

pub(crate) fn transport_failed(error: &TransportError) {
    let reason = transport_reason(error);
    emit(&HANDSHAKE_FAILED, |fields| {
        fields.label("reason", reason);
        write_progress(fields, Some(error));
    });
}

fn write_progress(fields: &mut octarium_logging::EventFields, error: Option<&TransportError>) {
    if let Some(TransportError::WriteTimeout { written, total }) = error {
        fields
            .unsigned("written_bytes", *written as u64)
            .unsigned("frame_bytes", *total as u64);
    }
}

pub(crate) fn output_refused(reason: OutputErrorCode) {
    let reason = match reason {
        OutputErrorCode::Unauthorized => "unauthorized",
        OutputErrorCode::Expired => "expired",
        OutputErrorCode::Revoked => "revoked",
        OutputErrorCode::InvalidCursor => "invalid_cursor",
        OutputErrorCode::InvalidMessage => "invalid_message",
        OutputErrorCode::ResourceLimit => "resource_limit",
        OutputErrorCode::Stopping => "stopping",
    };
    emit(&CLIENT_REFUSED, |fields| {
        fields
            .label("lane", Lane::PtyOutput.label())
            .label("reason", reason);
    });
}

fn emit(spec: &'static EventSpec, fields: impl FnOnce(&mut octarium_logging::EventFields)) {
    if let Some(logger) = LOGGER.get() {
        logger.emit(spec, &LogContext::new(), fields);
    }
}

fn handshake_reason(error: &HandshakeError) -> &'static str {
    match error {
        HandshakeError::Transport(error) => transport_reason(error),
        HandshakeError::Protocol(_) => "protocol",
        HandshakeError::UnexpectedFrame { .. } => "unexpected_frame",
        HandshakeError::Refused(refusal) => match refusal.reason {
            RefusalReason::VersionMismatch { .. } => "version_mismatch",
            RefusalReason::Unauthorized => "unauthorized",
            RefusalReason::Busy => "busy",
            RefusalReason::ShuttingDown => "shutting_down",
            RefusalReason::InvalidRequest => "invalid_request",
        },
    }
}

fn transport_reason(error: &TransportError) -> &'static str {
    match error {
        TransportError::Closed => "closed",
        TransportError::Backpressure => "backpressure",
        TransportError::Io(_) => "io",
        TransportError::Timeout => "timeout",
        TransportError::WriteTimeout { .. } => "write_timeout",
    }
}

#[cfg(test)]
mod tests;
