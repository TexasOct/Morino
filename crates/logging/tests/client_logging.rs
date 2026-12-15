use std::{fs, time::Duration};

use octarium_logging::{
    DiagnosticOptions, DiagnosticScope, EmitOutcome, EventSource, EventSpec, FieldKind, FieldSpec,
    IdentityKind, Level, LogContext, LoggingOptions, ProcessRole, Profile, Retention, start,
};
use tracing_subscriber::layer::SubscriberExt as _;

static COMPLETE: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Info,
    "runtime.request.completed",
    "Request completed",
    &[
        FieldSpec::new("duration_ms", FieldKind::Unsigned),
        FieldSpec::new(
            "outcome",
            FieldKind::Label(&["completed", "cancelled", "failed"]),
        ),
        FieldSpec::new("version", FieldKind::Version),
    ],
);
static DETAIL: EventSpec = EventSpec::new(
    "octarium::runtime::wire",
    Level::Trace,
    "runtime.event.applied",
    "Runtime event applied",
    &[],
);
static DEBUG: EventSpec = EventSpec::new(
    "octarium::runtime",
    Level::Debug,
    "runtime.command.sent",
    "Command sent",
    &[],
);

// This is a best-effort nonblocking logger. Test callers retry only an explicit
// not-admitted result so delivery assertions concern an actually queued record.
fn submit(
    logger: &octarium_logging::Logger,
    spec: &'static EventSpec,
    context: &LogContext,
    mut fields: impl FnMut(&mut octarium_logging::EventFields),
) -> u64 {
    for attempt in 1..=100 {
        match logger.emit(spec, context, &mut fields) {
            EmitOutcome::Submitted => return attempt,
            EmitOutcome::NotAccepted => std::thread::sleep(Duration::from_millis(1)),
            other => panic!("unexpected emission outcome: {other:?}"),
        }
    }
    panic!("test output queue did not accept within bounded retries");
}

fn options(root: &std::path::Path) -> LoggingOptions {
    LoggingOptions::new()
        .with_directory(root)
        .unwrap()
        .with_stderr(false)
}

#[test]
fn dual_rendering_is_correlated_private_and_ambient_tracing_cannot_spoof_it() {
    let root = tempfile::tempdir().unwrap();
    let guard = start(options(root.path())).unwrap();
    let logger = guard.logger();
    let service = logger
        .reference(IdentityKind::Service, None, "SECRET_SERVICE")
        .unwrap();
    let session = logger
        .reference(
            IdentityKind::Session,
            Some(&service),
            "SECRET_BODY/token/path",
        )
        .unwrap();
    let owner = logger
        .reference(IdentityKind::RuntimeOwner, Some(&service), "owner1")
        .unwrap();
    let context = LogContext::new()
        .with_reference(IdentityKind::Session, session)
        .with_generation(1)
        .with_observation(owner, 42, EventSource::Stdout);
    let subscriber = tracing_subscriber::registry().with(logger.tracing_layer());
    let mut attempts = 0;
    tracing::subscriber::with_default(subscriber, || {
        let span = tracing::info_span!("SECRET_SPAN", session_ref = "SECRET_SESSION");
        let _entered = span.enter();
        tracing::error!(target: "octarium::runtime", event = "runtime.request.completed", message = "SECRET_RAW_ERROR");
        tracing::warn!(target: "gpui", "SECRET_DEPENDENCY");
        attempts = submit(&logger, &COMPLETE, &context, |fields| {
            fields
                .unsigned("duration_ms", 12)
                .label("outcome", "completed")
                .label("outcome", "SECRET_ERROR")
                .version("version", "SECRET\nTOKEN")
                .unsigned("SECRET_UNKNOWN_FIELD", 99);
        });
    });
    let directory = logger.directory().unwrap().to_owned();
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let text = fs::read_to_string(directory.join("segment-00000001.log")).unwrap();
    let json = fs::read_to_string(directory.join("segment-00000001.jsonl")).unwrap();
    assert!(!text.contains("SECRET"));
    assert!(!json.contains("SECRET"));
    assert!(!text.contains('\u{1b}'));
    let records: Vec<serde_json::Value> = json
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let record = records
        .iter()
        .find(|record| record["event"] == COMPLETE.name())
        .unwrap();
    assert_eq!(record["fields"]["duration_ms"], 12);
    assert_eq!(record["context"]["observation"]["event_seq"], 42);
    assert!(text.contains(&format!("record={}", record["record_seq"])));
    assert_eq!(logger.health().invalid_fields(), 3 * attempts);
    let manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(directory.join("run.json")).unwrap()).unwrap();
    assert_eq!(manifest["closed"], true);
    assert_eq!(manifest["finalized"], true);
    assert_eq!(manifest["all_outputs_complete"], true);
    assert_eq!(manifest["health"]["files_text"]["status"], "closed");
}

#[test]
fn filtered_constructors_are_lazy_and_profiles_are_not_compilation_modes() {
    let root = tempfile::tempdir().unwrap();
    let guard = start(options(root.path())).unwrap();
    let logger = guard.logger();
    assert_eq!(logger.profile(), Profile::Daily);
    assert_eq!(
        logger.emit(&DEBUG, &LogContext::new(), |_| panic!("filtered work ran")),
        EmitOutcome::Filtered
    );
    guard.shutdown(Duration::from_millis(500));
    let dev = start(options(root.path()).with_profile(Profile::Development)).unwrap();
    submit(&dev.logger(), &DEBUG, &LogContext::new(), |_| {});
    assert!(
        dev.logger()
            .directory()
            .unwrap()
            .parent()
            .unwrap()
            .ends_with("development")
    );
    dev.shutdown(Duration::from_millis(500));
}

#[test]
fn process_role_is_explicit_and_recorded_for_daemon_owned_runs() {
    let root = tempfile::tempdir().unwrap();
    let guard = start(options(root.path()).with_process_role(ProcessRole::Daemon)).unwrap();
    submit(&guard.logger(), &COMPLETE, &LogContext::new(), |fields| {
        fields.unsigned("duration_ms", 1);
    });
    let directory = guard.logger().directory().unwrap().to_path_buf();
    guard.shutdown(Duration::from_millis(500));
    let json = fs::read_to_string(directory.join("segment-00000001.jsonl")).unwrap();
    let records: Vec<serde_json::Value> = json
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let completed = records
        .iter()
        .find(|record| record["event"] == COMPLETE.name())
        .unwrap();
    assert_eq!(completed["process_role"], "daemon");
    let started = records
        .iter()
        .find(|record| record["event"] == "logging.started")
        .unwrap();
    assert_eq!(started["process_role"], "daemon");
}

#[test]
fn diagnostic_reconfiguration_does_not_extend_expiry_and_never_leaks_into_restart() {
    let root = tempfile::tempdir().unwrap();
    let guard = start(options(root.path())).unwrap();
    let logger = guard.logger();
    let options = DiagnosticOptions::new(&[DiagnosticScope::Wire])
        .unwrap()
        .with_level(Level::Trace)
        .unwrap()
        .with_duration(Duration::from_millis(100))
        .unwrap();
    logger.start_diagnostic(options).unwrap();
    submit(&logger, &DETAIL, &LogContext::new(), |_| {});
    logger
        .start_diagnostic(DiagnosticOptions::new(&[DiagnosticScope::Sessions]).unwrap())
        .unwrap();
    assert!(logger.diagnostic_status().unwrap().remaining() <= Duration::from_millis(100));
    assert_eq!(
        logger.emit(&DETAIL, &LogContext::new(), |_| panic!("wrong scope")),
        EmitOutcome::Filtered
    );
    std::thread::sleep(Duration::from_millis(120));
    assert!(logger.diagnostic_status().is_none());
    assert_eq!(
        logger.emit(&DEBUG, &LogContext::new(), |_| {}),
        EmitOutcome::Filtered
    );
    guard.shutdown(Duration::from_millis(500));
    let fresh = start(LoggingOptions::new().with_files(false).with_stderr(false)).unwrap();
    assert!(fresh.logger().diagnostic_status().is_none());
    fresh.shutdown(Duration::from_millis(500));
}

#[test]
fn pseudonyms_are_scoped_run_local_bounded_and_do_not_store_identity_strings() {
    let first = start(LoggingOptions::new().with_files(false).with_stderr(false)).unwrap();
    let logger = first.logger();
    let a = logger.reference(IdentityKind::Service, None, "a").unwrap();
    let b = logger.reference(IdentityKind::Service, None, "b").unwrap();
    let x = logger
        .reference(IdentityKind::RpcRequest, Some(&a), "gui-1")
        .unwrap();
    assert_ne!(
        x,
        logger
            .reference(IdentityKind::RpcRequest, Some(&b), "gui-1")
            .unwrap()
    );
    assert_eq!(
        x,
        logger
            .reference(IdentityKind::RpcRequest, Some(&a), "gui-1")
            .unwrap()
    );
    assert!(
        logger
            .reference(IdentityKind::Session, None, &"x".repeat(4097))
            .is_none()
    );
    let second = start(LoggingOptions::new().with_files(false).with_stderr(false)).unwrap();
    assert_ne!(
        a,
        second
            .logger()
            .reference(IdentityKind::Service, None, "a")
            .unwrap()
    );
    first.shutdown(Duration::from_millis(500));
    second.shutdown(Duration::from_millis(500));
}

#[test]
fn file_start_failure_is_degraded_not_a_startup_crash() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("not-a-directory");
    fs::write(&file, "keep").unwrap();
    let guard = start(options(&file)).unwrap();
    assert!(guard.health().is_file_start_failed());
    assert!(guard.logger().directory().is_none());
    guard.shutdown(Duration::from_millis(500));
    assert_eq!(fs::read_to_string(file).unwrap(), "keep");
}

#[test]
fn diagnostic_and_retention_bounds_cannot_be_bypassed_by_builders() {
    assert!(DiagnosticOptions::new(&[]).is_err());
    let diagnostic = DiagnosticOptions::new(&[DiagnosticScope::Wire]).unwrap();
    assert!(diagnostic.clone().with_duration(Duration::ZERO).is_err());
    assert!(
        diagnostic
            .clone()
            .with_duration(Duration::from_secs(3601))
            .is_err()
    );
    assert!(diagnostic.with_level(Level::Info).is_err());
    assert!(Retention::new(1, 1, 1, Duration::ZERO).is_err());
    assert!(Retention::new(u64::MAX, u64::MAX, u64::MAX, Duration::ZERO).is_err());
}
