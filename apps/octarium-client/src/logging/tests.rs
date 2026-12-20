use super::*;

#[test]
fn inventory_is_valid() {
    octarium_logging::validate_inventory(INVENTORY).unwrap();
}

#[test]
fn lifecycle_events_encode_without_invalid_fields() {
    let logger = test_logger();
    #[cfg(all(target_os = "macos", feature = "gpui"))]
    started(LaunchMode::Attach, Host::Gpui);
    #[cfg(all(target_os = "macos", not(feature = "gpui")))]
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
    ui_feedback(octarium_ui_kit::design::FeedbackLevel::Info, false);
    ui_feedback(octarium_ui_kit::design::FeedbackLevel::Warning, true);
    ui_feedback(octarium_ui_kit::design::FeedbackLevel::Error, false);
    for stage in [
        "stage",
        "stage_worker",
        "checkpoint",
        "browser_shutdown",
        "swap",
        "commit_worker",
    ] {
        update_install_failed(stage);
    }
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
        octarium_logging::start(LoggingOptions::new().with_files(false).with_stderr(false)).unwrap()
    });
    let _ = LOGGER.set(guard.logger());
    LOGGER.get().expect("test logger installed")
}
