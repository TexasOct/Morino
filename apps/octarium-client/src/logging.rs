//! Client-owned logging lifecycle and bounded event vocabulary.
//!
//! Each client executable owns one [`LoggingGuard`] for its process lifetime.
//! After startup one cloneable [`Logger`] handle is installed in a process-wide
//! [`OnceLock`]; IPC and runtime workers read it through the helpers below and
//! emit only the static schemas in [`INVENTORY`]. Raw errors, paths,
//! credentials and protocol payloads stay out of the durable sinks.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

use std::{process::ExitCode, sync::OnceLock, time::Duration};

use crate::management::FailureKind;
use octarium_logging::{
    BuildInfo, Compilation, EventSpec, FieldKind, FieldSpec, IdentityKind, InitError, Level,
    LogContext, Logger, LoggingGuard, LoggingOptions, ProcessRole, start as start_logging,
};

mod failure;
pub(crate) use failure::FailureCause;
use failure::{API_CODES, MANAGEMENT_KINDS, api_code_label};

const TARGET: &str = "octarium::client";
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

/// Host label of the current process's log schema. Both labels stay defined in
/// every build so one host's binaries report the same vocabulary as the other.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Host {
    AppKit,
    Gpui,
}

impl Host {
    const fn as_str(self) -> &'static str {
        match self {
            Self::AppKit => "appkit",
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

static MESSAGE_WINDOW: EventSpec = EventSpec::new(
    TARGET,
    Level::Info,
    "client.message_window.changed",
    "Bounded message window transition",
    &[
        FieldSpec::new(
            "stage",
            FieldKind::Label(&[
                "demand",
                "page_failed",
                "admission_failed",
                "viewport_failed",
                "jump_latest",
            ]),
        ),
        FieldSpec::new("error_code", FieldKind::Label(API_CODES)),
        FieldSpec::new("pages", FieldKind::Unsigned),
        FieldSpec::new("entries", FieldKind::Unsigned),
        FieldSpec::new("bytes", FieldKind::Unsigned),
    ],
);

#[allow(dead_code)]
pub(crate) fn message_window(
    stage: &'static str,
    code: Option<octarium_api::ErrorCode>,
    pages: usize,
    entries: usize,
    bytes: usize,
) {
    emit(&MESSAGE_WINDOW, |fields| {
        fields
            .label("stage", stage)
            .label("error_code", code.map(api_code_label).unwrap_or("none"))
            .unsigned("pages", pages as u64)
            .unsigned("entries", entries as u64)
            .unsigned("bytes", bytes as u64);
    });
}

static HISTORY_QUERY: EventSpec = EventSpec::new(
    "octarium::client::history",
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
    code: Option<octarium_api::ErrorCode>,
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
    "octarium::client::workspace",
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
    "octarium::client::session",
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

pub(crate) fn session_reading_ready(
    selection_id: u64,
    pane: u64,
    source: &'static str,
    duration: Duration,
) {
    if let Some(logger) = logger() {
        logger.emit(&SESSION_READING, &LogContext::new(), |fields| {
            fields
                .unsigned("selection_id", selection_id)
                .unsigned("pane", pane)
                .label("source", source)
                .unsigned("duration_us", duration.as_micros() as u64);
        });
    }
}

static INVENTORY: &[&EventSpec] = &[
    &WORKSPACE_SELECTION,
    &SESSION_READING,
    &HISTORY_QUERY,
    &MESSAGE_WINDOW,
    &UI_FEEDBACK,
    &CLIENT_STARTED,
    &CLIENT_RUN_COMPLETED,
    &CLIENT_CONNECTED,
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
            eprintln!("octarium-ui logging unavailable: {error}");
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
    debug_assert!(octarium_logging::validate_inventory(INVENTORY).is_ok());
    start_logging(options())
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
    if std::env::var_os("OCTARIUM_LOG_DIR").is_none() {
        let directory = octarium_paths::UserPaths::discover().logs();
        if let Ok(selected) = options.clone().with_directory(directory) {
            options = selected;
        }
    }
    options
}

fn install(logger: Logger) {
    let _ = LOGGER.set(logger);
}

#[cfg(test)]
pub(crate) fn start_workspace_probe() -> Option<LoggingGuard> {
    std::env::var_os("OCTARIUM_WORKSPACE_PROBE_LOG")?;
    let guard = start_logging(options().with_files(false)).expect("workspace probe logging");
    install(guard.logger());
    Some(guard)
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
pub(crate) fn ui_feedback(level: octarium_ui_theme::design::FeedbackLevel, queued: bool) {
    emit(&UI_FEEDBACK, |fields| {
        fields.label("outcome", if queued { "queued" } else { "admitted" });
        fields.label("severity", level.label());
    });
}

pub(crate) fn connected() {
    emit(&CLIENT_CONNECTED, |_| {});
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
    service: Option<&octarium_api::ServiceId>,
    workspace: Option<&octarium_api::WorkspaceKey>,
    request: u64,
    elapsed: Duration,
) {
    if let Some(logger) = LOGGER.get() {
        let context = failure_context(logger, service, workspace, request);
        emit_worker_failure(logger, &context, stage, cause, elapsed);
    }
}

pub(crate) fn heartbeat_degraded(
    server: &octarium_protocol::ServerIdentity,
    health: crate::LinkHealth,
    misses: u32,
) {
    let reason = match health {
        crate::LinkHealth::Suspect => "pong_timeout",
        crate::LinkHealth::ControlCongested => "control_admission",
        _ => return,
    };
    if let Some(logger) = LOGGER.get() {
        let service = octarium_api::BackendId::parse(server.backend_id.clone())
            .ok()
            .map(|backend| octarium_api::ServiceId {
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
    service: Option<&octarium_api::ServiceId>,
    workspace: Option<&octarium_api::WorkspaceKey>,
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
) -> octarium_logging::EmitOutcome {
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

fn emit(spec: &'static EventSpec, fields: impl FnOnce(&mut octarium_logging::EventFields)) {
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
mod tests {
    use super::*;

    #[test]
    fn inventory_is_valid() {
        octarium_logging::validate_inventory(INVENTORY).unwrap();
    }

    #[test]
    fn lifecycle_events_encode_without_invalid_fields() {
        let logger = test_logger();
        started(LaunchMode::Attach, Host::AppKit);
        connected();
        connect_failed(FailureKind::Unavailable);
        worker_ready();
        worker_failed(
            "connect",
            FailureCause::LocalState,
            None,
            None,
            1,
            Duration::ZERO,
        );
        ui_feedback(octarium_ui_theme::design::FeedbackLevel::Info, false);
        ui_feedback(octarium_ui_theme::design::FeedbackLevel::Warning, true);
        ui_feedback(octarium_ui_theme::design::FeedbackLevel::Error, false);
        completed(Duration::from_millis(1), false);
        assert_eq!(logger.health().invalid_fields(), 0);
    }

    #[test]
    fn observation_failures_are_scoped_private_and_not_coalesced() {
        use octarium_api::{BackendId, ErrorCode, ServiceId, WorkspaceKey};
        use octarium_domain::workspace::WorkspaceId;
        use octarium_logging::EmitOutcome;

        let root = tempfile::tempdir().unwrap();
        let guard = octarium_logging::start(
            LoggingOptions::new()
                .with_directory(root.path())
                .unwrap()
                .with_stderr(false),
        )
        .unwrap();
        let logger = guard.logger();
        let service = ServiceId {
            backend: BackendId::parse("SECRET-backend").unwrap(),
            epoch: 19,
        };
        let workspace = WorkspaceKey {
            backend: service.backend.clone(),
            workspace: WorkspaceId::parse("SECRET-workspace").unwrap(),
        };
        for epoch in [19, 19, 20] {
            let service = ServiceId {
                epoch,
                ..service.clone()
            };
            let context = failure_context(&logger, Some(&service), Some(&workspace), 42);
            let mut submitted = false;
            for _ in 0..100 {
                match emit_worker_failure(
                    &logger,
                    &context,
                    "events",
                    FailureCause::Observation(Some(ErrorCode::SynchronizationFailed)),
                    Duration::from_millis(17),
                ) {
                    EmitOutcome::Submitted => {
                        submitted = true;
                        break;
                    }
                    EmitOutcome::NotAccepted => std::thread::sleep(Duration::from_millis(1)),
                    other => panic!("failure boundary was filtered or invalid: {other:?}"),
                }
            }
            assert!(submitted);
        }
        assert_eq!(logger.health().invalid_fields(), 0);
        let directory = logger.directory().unwrap().to_owned();
        assert!(guard.shutdown(Duration::from_secs(2)).is_completed());
        let json = std::fs::read_to_string(directory.join("segment-00000001.jsonl")).unwrap();
        let text = std::fs::read_to_string(directory.join("segment-00000001.log")).unwrap();
        assert!(!json.contains("SECRET"));
        assert!(!text.contains("SECRET"));
        let records: Vec<serde_json::Value> = json
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|record| record["event"] == "client.worker.failed")
            .collect();
        assert_eq!(
            records.len(),
            3,
            "terminal boundaries must not advisory-coalesce"
        );
        for record in &records {
            assert_eq!(record["fields"]["scope"], "workspace");
            assert_eq!(record["fields"]["cause"], "observation_failed");
            assert_eq!(record["fields"]["error_code"], "synchronization_failed");
            assert_eq!(record["fields"]["recovery"], "select_again");
            assert_eq!(record["fields"]["duration_ms"], 17);
            assert!(!record["context"].as_object().unwrap().is_empty());
        }
        assert_eq!(records[0]["context"], records[1]["context"]);
        assert_ne!(
            records[0]["context"], records[2]["context"],
            "epoch scopes the refs"
        );
    }

    fn test_logger() -> &'static Logger {
        static GUARD: OnceLock<LoggingGuard> = OnceLock::new();
        let guard = GUARD.get_or_init(|| {
            octarium_logging::start(LoggingOptions::new().with_files(false).with_stderr(false))
                .unwrap()
        });
        let _ = LOGGER.set(guard.logger());
        LOGGER.get().expect("test logger installed")
    }
}
