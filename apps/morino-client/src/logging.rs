#![cfg_attr(any(target_os = "ios", target_os = "android"), allow(dead_code))]
//! Client-owned logging lifecycle and bounded event vocabulary.
//!
//! Each client executable owns one [`LoggingGuard`] for its process lifetime.
//! After startup one cloneable [`Logger`] handle is installed in a process-wide
//! [`OnceLock`]; IPC and runtime workers read it through the helpers below and
//! emit only the static schemas in [`INVENTORY`]. Raw errors, paths,
//! credentials and protocol payloads stay out of the durable sinks.

use std::{process::ExitCode, sync::OnceLock, time::Duration};

use morino_api::{BackendId, ErrorCode, ServiceId, WorkspaceKey};
use morino_logging::{
    BuildInfo, Compilation, EmitOutcome, EventFields, EventSpec, FieldKind, FieldSpec,
    IdentityKind, InitError, Level, LogContext, Logger, LoggingGuard, LoggingOptions, ProcessRole,
};
use morino_paths::UserPaths;
use morino_protocol::ServerIdentity;
use morino_ui_kit::design::FeedbackLevel;

use crate::{LinkHealth, management::FailureKind};

mod failure;
pub(crate) use failure::FailureCause;
use failure::{API_CODES, MANAGEMENT_KINDS, api_code_label};

const TARGET: &str = "morino::client";
const SHUTDOWN_BUDGET: Duration = Duration::from_millis(500);

static LOGGER: OnceLock<Logger> = OnceLock::new();

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum LaunchMode {
    Attach,
    Managed,
}

impl LaunchMode {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Attach => "attach",
            Self::Managed => "managed",
        }
    }
}

/// Host label of the current process's log schema.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Host {
    #[cfg(all(target_os = "macos", not(feature = "gpui")))]
    AppKit,
    #[cfg(all(target_os = "macos", feature = "gpui"))]
    Gpui,
}

impl Host {
    const fn as_str(self) -> &'static str {
        match self {
            #[cfg(all(target_os = "macos", not(feature = "gpui")))]
            Self::AppKit => "appkit",
            #[cfg(all(target_os = "macos", feature = "gpui"))]
            Self::Gpui => "gpui",
        }
    }
}

static CLIENT_STARTED: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "client.start.completed",
    "Client started",
    &[
        FieldSpec::new("launch", FieldKind::Label(&["attach", "managed"])),
        FieldSpec::new("host", FieldKind::Label(&["appkit", "gpui"])),
    ],
);
static CLIENT_RUN_COMPLETED: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "client.run.completed",
    "Client run completed",
    &[
        FieldSpec::new("outcome", FieldKind::Label(&["success", "failure"])),
        FieldSpec::new("duration_ms", FieldKind::Unsigned),
    ],
);
static CLIENT_CONNECTED: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "client.connect.completed",
    "Client connected to the daemon",
    &[],
);
static CLIENT_REMOTE_CARRIER: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "client.remote.carrier",
    "Paired remote connection selected a carrier",
    &[
        FieldSpec::new("mode", FieldKind::Label(&["direct", "relay"])),
        FieldSpec::new(
            "carrier",
            FieldKind::Label(&["p2p_quic", "relay", "direct_quic", "direct_tls"]),
        ),
        FieldSpec::new(
            "fallback",
            FieldKind::Label(&[
                "none",
                "unsupported",
                "timeout",
                "p2p_failed",
                "quic_failed",
                "disabled",
            ]),
        ),
        FieldSpec::new("duration_ms", FieldKind::Unsigned),
    ],
);
static CLIENT_CONNECT_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "client.connect.failed",
    "Client could not connect to the daemon",
    &[FieldSpec::new(
        "kind",
        FieldKind::Label(&[
            "unavailable",
            "denied",
            "wrong_backend",
            "incompatible",
            "startup",
            "invalid_state",
            "unsupported",
            "io",
            "other",
        ]),
    )],
)
.with_advisory_limit();
static CLIENT_WORKER_READY: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "client.worker.ready",
    "Client worker connected",
    &[],
);
static CLIENT_WORKER_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "client.worker.failed",
    "Client connection or workspace observation became unavailable",
    &[
        FieldSpec::new("stage", FieldKind::Label(&["connect", "select", "events"])),
        FieldSpec::new("scope", FieldKind::Label(&["connection", "workspace"])),
        FieldSpec::new(
            "cause",
            FieldKind::Label(&[
                "end_of_stream",
                "protocol",
                "stale_epoch",
                "transport",
                "observation_failed",
                "released",
                "api",
                "management",
                "local_state",
            ]),
        ),
        FieldSpec::new("error_code", FieldKind::Label(API_CODES)),
        FieldSpec::new("management_kind", FieldKind::Label(MANAGEMENT_KINDS)),
        FieldSpec::new(
            "recovery",
            FieldKind::Label(&["explicit_reconnect", "select_again", "review_configuration"]),
        ),
        FieldSpec::new("duration_ms", FieldKind::Unsigned),
    ],
);

static HEARTBEAT_DEGRADED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "client.connection.heartbeat_degraded",
    "Connection liveness probe degraded; automatic disconnect is disabled",
    &[
        FieldSpec::new(
            "reason",
            FieldKind::Label(&["pong_timeout", "control_admission"]),
        ),
        FieldSpec::new("misses", FieldKind::Unsigned),
        FieldSpec::new("enforcement", FieldKind::Label(&["advisory"])),
    ],
)
.with_advisory_limit();

// Admission is not rendering or another backend failure. Keep all severities
// at DEBUG; the owning failure boundary emits the one durable primary event.
static UI_FEEDBACK: EventSpec = EventSpec::new(
    TARGET,
    Level::Debug,
    "client.ui.feedback",
    "UI notification admitted",
    &[
        FieldSpec::new("outcome", FieldKind::Label(&["admitted", "queued"])),
        FieldSpec::new("severity", FieldKind::Label(&["error", "warning", "info"])),
    ],
);

static UPDATE_INSTALL_FAILED: EventSpec = EventSpec::new(
    TARGET,
    Level::Warn,
    "client.update.install_failed",
    "Client update installation could not complete",
    &[FieldSpec::new(
        "stage",
        FieldKind::Label(&[
            "stage",
            "stage_worker",
            "checkpoint",
            "swap",
            "commit_worker",
            "restart",
        ]),
    )],
);

static HISTORY_QUERY: EventSpec = EventSpec::new(
    "morino::client::history",
    Level::Info,
    "client.history.query",
    "History query reached an IPC outcome",
    &[
        FieldSpec::new("request_sequence", FieldKind::Unsigned),
        FieldSpec::new("older", FieldKind::Boolean),
        FieldSpec::new("anchored", FieldKind::Boolean),
        FieldSpec::new(
            "stage",
            FieldKind::Label(&[
                "encode",
                "transport",
                "daemon_reply",
                "timeout",
                "decode",
                "complete",
            ]),
        ),
        FieldSpec::new("error_code", FieldKind::Label(API_CODES)),
        FieldSpec::new("duration_ms", FieldKind::Unsigned),
    ],
);

pub(crate) fn history_query(
    sequence: u64,
    older: bool,
    anchored: bool,
    stage: &'static str,
    code: Option<ErrorCode>,
    duration: Duration,
) {
    if let Some(logger) = logger() {
        logger.emit(&HISTORY_QUERY, &LogContext::new(), |fields| {
            fields
                .unsigned("request_sequence", sequence)
                .boolean("older", older)
                .boolean("anchored", anchored)
                .label("stage", stage)
                .label("error_code", code.map(api_code_label).unwrap_or("none"))
                .unsigned("duration_ms", duration.as_millis() as u64);
        });
    }
}

static WORKSPACE_SELECTION: EventSpec = EventSpec::new(
    "morino::client::workspace",
    Level::Info,
    "client.workspace.selection",
    "Workspace selection reached a measured stage",
    &[
        FieldSpec::new("selection_id", FieldKind::Unsigned),
        FieldSpec::new(
            "stage",
            FieldKind::Label(&[
                "layout_checkpoint",
                "opening_model",
                "outgoing_observation",
                "retained_lane",
                "prewarmed_lane",
                "connect_bootstrap",
                "registry_snapshot",
                "acquire",
                "subscribe_snapshot",
                "observing_model",
            ]),
        ),
        FieldSpec::new("outcome", FieldKind::Label(&["ready", "error", "deadline"])),
        FieldSpec::new("duration_us", FieldKind::Unsigned),
    ],
);

pub(crate) fn workspace_selection(
    selection_id: u64,
    stage: &'static str,
    outcome: &'static str,
    duration: Duration,
) {
    if let Some(logger) = logger() {
        logger.emit(&WORKSPACE_SELECTION, &LogContext::new(), |fields| {
            fields
                .unsigned("selection_id", selection_id)
                .label("stage", stage)
                .label("outcome", outcome)
                .unsigned("duration_us", duration.as_micros() as u64);
        });
    }
}

static SESSION_READING: EventSpec = EventSpec::new(
    "morino::client::session",
    Level::Info,
    "client.session.reading_ready",
    "Session reading viewport became ready after showing its loading state",
    &[
        FieldSpec::new("selection_id", FieldKind::Unsigned),
        FieldSpec::new("pane", FieldKind::Unsigned),
        FieldSpec::new("source", FieldKind::Label(&["preview", "live"])),
        FieldSpec::new("duration_us", FieldKind::Unsigned),
    ],
);

static INVENTORY: &[&EventSpec] = &[
    &WORKSPACE_SELECTION,
    &SESSION_READING,
    &HISTORY_QUERY,
    &UI_FEEDBACK,
    &UPDATE_INSTALL_FAILED,
    &CLIENT_STARTED,
    &CLIENT_RUN_COMPLETED,
    &CLIENT_CONNECTED,
    &CLIENT_REMOTE_CARRIER,
    &CLIENT_CONNECT_FAILED,
    &CLIENT_WORKER_READY,
    &CLIENT_WORKER_FAILED,
    &HEARTBEAT_DEGRADED,
];

/// Starts the client logger after CLI parsing and installs its process handle.
///
/// A logging startup failure is reported on stderr and never blocks the UI.
pub(crate) fn begin(launch: LaunchMode, host: Host) -> Option<LoggingGuard> {
    match start() {
        Ok(guard) => {
            install(guard.logger());
            started(launch, host);
            Some(guard)
        }
        Err(error) => {
            eprintln!("morino-ui logging unavailable: {error}");
            None
        }
    }
}

/// Records the run outcome and shuts the logger down before returning the exit code.
pub(crate) fn finish(guard: Option<LoggingGuard>, duration: Duration, code: ExitCode) -> ExitCode {
    completed(duration, code == ExitCode::SUCCESS);
    if let Some(guard) = guard {
        shutdown(guard);
    }
    code
}

fn start() -> Result<LoggingGuard, InitError> {
    debug_assert!(morino_logging::validate_inventory(INVENTORY).is_ok());
    morino_logging::start(options())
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
        .with_process_role(ProcessRole::Client)
        .with_build(build);
    if std::env::var_os("MORINO_LOG_DIR").is_none() {
        let directory = UserPaths::discover().logs();
        if let Ok(selected) = options.clone().with_directory(directory) {
            options = selected;
        }
    }
    options
}

fn install(logger: Logger) {
    let _ = LOGGER.set(logger);
}

/// The installed logger, when diagnostics were admitted at startup.
pub(crate) fn logger() -> Option<Logger> {
    LOGGER.get().cloned()
}

fn shutdown(guard: LoggingGuard) {
    let _ = guard.shutdown(SHUTDOWN_BUDGET);
}

fn started(launch: LaunchMode, host: Host) {
    emit(&CLIENT_STARTED, |fields| {
        fields
            .label("launch", launch.as_str())
            .label("host", host.as_str());
    });
}

fn completed(duration: Duration, success: bool) {
    emit(&CLIENT_RUN_COMPLETED, |fields| {
        fields
            .label("outcome", if success { "success" } else { "failure" })
            .unsigned(
                "duration_ms",
                duration.as_millis().min(u64::MAX as u128) as u64,
            );
    });
}

/// Record delivery metadata only. Authored text can contain user data and must
/// never enter durable logs, including when a burst waits for the next toast slot.
pub(crate) fn ui_feedback(level: FeedbackLevel, queued: bool) {
    emit(&UI_FEEDBACK, |fields| {
        fields.label("outcome", if queued { "queued" } else { "admitted" });
        fields.label("severity", level.label());
    });
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn update_install_failed(stage: &'static str) {
    emit(&UPDATE_INSTALL_FAILED, |fields| {
        fields.label("stage", stage);
    });
}

pub(crate) fn connected() {
    emit(&CLIENT_CONNECTED, |_| {});
}

pub(crate) fn remote_carrier(
    mode: &'static str,
    carrier: &'static str,
    fallback: &'static str,
    duration: Duration,
) {
    emit(&CLIENT_REMOTE_CARRIER, |fields| {
        fields
            .label("mode", mode)
            .label("carrier", carrier)
            .label("fallback", fallback)
            .unsigned(
                "duration_ms",
                duration.as_millis().min(u64::MAX as u128) as u64,
            );
    });
}

pub(crate) fn connect_failed(kind: FailureKind) {
    emit(&CLIENT_CONNECT_FAILED, |fields| {
        fields.label("kind", failure_label(kind));
    });
}

pub(crate) fn worker_ready() {
    emit(&CLIENT_WORKER_READY, |_| {});
}

pub(crate) fn worker_failed(
    stage: &'static str,
    cause: FailureCause,
    service: Option<&ServiceId>,
    workspace: Option<&WorkspaceKey>,
    request: u64,
    elapsed: Duration,
) {
    if let Some(logger) = LOGGER.get() {
        let context = failure_context(logger, service, workspace, request);
        emit_worker_failure(logger, &context, stage, cause, elapsed);
    }
}

pub(crate) fn heartbeat_degraded(server: &ServerIdentity, health: LinkHealth, misses: u32) {
    let reason = match health {
        LinkHealth::Suspect => "pong_timeout",
        LinkHealth::ControlCongested => "control_admission",
        _ => return,
    };
    if let Some(logger) = LOGGER.get() {
        let service = BackendId::parse(server.backend_id.clone())
            .ok()
            .map(|backend| ServiceId {
                backend,
                epoch: server.epoch.0,
            });
        let context = failure_context(logger, service.as_ref(), None, 0);
        logger.emit(&HEARTBEAT_DEGRADED, &context, |fields| {
            fields
                .label("reason", reason)
                .unsigned("misses", misses as u64)
                .label("enforcement", "advisory");
        });
    }
}

fn failure_context(
    logger: &Logger,
    service: Option<&ServiceId>,
    workspace: Option<&WorkspaceKey>,
    request: u64,
) -> LogContext {
    let mut context = LogContext::new();
    if let Some(service) = service {
        // Unambiguous serialization is used only as HMAC input, never as a field.
        let canonical = serde_json::to_string(service).expect("service identity serializes");
        if let Some(reference) = logger.reference(IdentityKind::Service, None, &canonical) {
            if let Some(workspace) = workspace.filter(|key| key.backend == service.backend)
                && let Some(workspace_ref) = logger.reference(
                    IdentityKind::Workspace,
                    Some(&reference),
                    workspace.workspace.as_str(),
                )
            {
                context = context.with_reference(IdentityKind::Workspace, workspace_ref);
            }
            if let Some(request_ref) = logger.reference(
                IdentityKind::Request,
                Some(&reference),
                &request.to_string(),
            ) {
                context = context.with_reference(IdentityKind::Request, request_ref);
            }
            context = context.with_reference(IdentityKind::Service, reference);
        }
    }
    context
}

fn emit_worker_failure(
    logger: &Logger,
    context: &LogContext,
    stage: &'static str,
    cause: FailureCause,
    elapsed: Duration,
) -> EmitOutcome {
    logger.emit(&CLIENT_WORKER_FAILED, context, |fields| {
        fields
            .label("stage", stage)
            .label(
                "scope",
                if stage == "connect" || cause.is_link() {
                    "connection"
                } else {
                    "workspace"
                },
            )
            .label("cause", cause.label())
            .label(
                "error_code",
                cause.api_code().map(api_code_label).unwrap_or("none"),
            )
            .label(
                "management_kind",
                cause.management_kind().map(failure_label).unwrap_or("none"),
            )
            .label("recovery", cause.recovery())
            .unsigned(
                "duration_ms",
                elapsed.as_millis().min(u64::MAX as u128) as u64,
            );
    })
}

fn emit(spec: &'static EventSpec, fields: impl FnOnce(&mut EventFields)) {
    if let Some(logger) = LOGGER.get() {
        logger.emit(spec, &LogContext::new(), fields);
    }
}

fn failure_label(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::Unavailable => "unavailable",
        FailureKind::Denied => "denied",
        FailureKind::WrongBackend => "wrong_backend",
        FailureKind::Incompatible => "incompatible",
        FailureKind::Startup => "startup",
        FailureKind::InvalidState => "invalid_state",
        FailureKind::Unsupported => "unsupported",
        FailureKind::Io => "io",
        // Desktop builds take the kind from another crate (`#[non_exhaustive]`
        // there); the mobile attach-only seam keeps the same wildcard.
        #[allow(unreachable_patterns, reason = "non_exhaustive outside this crate")]
        _ => "other",
    }
}

#[cfg(test)]
mod tests;
