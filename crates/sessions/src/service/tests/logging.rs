//! Lifecycle logging fields and terminal-outcome retention.

use super::*;

#[test]
fn logging_exact_stop_outcome_is_retained_once_across_repeated_and_late_observation() {
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let mut h = Harness::new();
    h.service.set_test_logger(logger.clone());
    h.open("PRIVATE_SESSION_SENTINEL");
    let id = SessionId::new("PRIVATE_SESSION_SENTINEL");
    let generation = h.run_start(&id);
    h.service.stop_generation(id.clone(), generation);
    assert!(h.service.apply_stop_outcome(RuntimeStopOutcome::Forced {
        session_id: id.clone(),
        generation,
        code: Some(9)
    }));
    assert!(!h.service.apply_stop_outcome(RuntimeStopOutcome::Stopped {
        session_id: id,
        generation,
        code: Some(0)
    }));
    for _ in 0..4 {
        h.service.log_lifecycle();
    }
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut records = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl" || e == "log") {
            let text = std::fs::read_to_string(&path).unwrap();
            assert!(!text.contains("PRIVATE_"));
            if path.extension().unwrap() == "jsonl" {
                records.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
    }
    let stops: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "runtime.stop.completed")
        .collect();
    assert_eq!(stops.len(), 1);
    assert_eq!(stops[0]["fields"]["outcome"], "forced");
}

#[test]
fn logging_nonzero_owner_queue_snapshot_keeps_service_and_diagnostic_operation() {
    let mut verified = false;
    for _ in 0..4 {
        if logging_owner_queue_attempt() {
            verified = true;
            break;
        }
    }
    assert!(
        verified,
        "runtime snapshot records were dropped on every attempt"
    );
}

/// One runtime-snapshot logging scenario. `false` means the bounded sink or the
/// shutdown budget dropped a record; the caller retries instead of reading
/// transport contention as a semantic failure.
fn logging_owner_queue_attempt() -> bool {
    let mut h = Harness::new();
    h.open("PRIVATE_QUEUE_SESSION_SENTINEL");
    let id = SessionId::new("PRIVATE_QUEUE_SESSION_SENTINEL");
    let generation = h.run_start(&id);
    h.service
        .send_command(
            &id,
            crate::pi::agent::commands::intent_from_command(
                serde_json::json!({"type":"get_state"}),
            )
            .unwrap(),
        )
        .unwrap();
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    h.service.set_test_logger(logger.clone());
    logger
        .start_diagnostic(
            octarium_logging::DiagnosticOptions::new(&[
                octarium_logging::DiagnosticScope::Sessions,
            ])
            .unwrap(),
        )
        .unwrap();
    let expected = serde_json::to_value(logger.diagnostic_observation().with_context(
        crate::instrumentation::service_context(&logger, &h.service.service, None, None),
    ))
    .unwrap();
    for _ in 0..5 {
        h.service.drain(Duration::from_millis(10));
    }
    let report = guard.shutdown(Duration::from_millis(500));
    let health = serde_json::to_value(report.health()).unwrap();
    let mut records = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e == "jsonl") {
            let text = std::fs::read_to_string(entry.path()).unwrap();
            assert!(!text.contains("PRIVATE_"));
            records.extend(
                text.lines()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
            );
        }
    }
    let owner: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "diagnostic.runtime_owner.snapshot")
        .collect();
    let queue: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "diagnostic.runtime_queue.snapshot")
        .collect();
    if !report.is_completed()
        || ((owner.is_empty() || queue.is_empty())
            && crate::test_support::log_sink_dropped(&health) > 0)
    {
        return false;
    }
    assert_eq!(owner.len(), 1);
    assert_eq!(owner[0]["context"], expected);
    assert_eq!(owner[0]["fields"]["session_count"], 1);
    assert!(
        owner[0]["fields"]["pending_command_count"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0]["context"], expected);
    assert_eq!(queue[0]["fields"]["generation"], generation);
    assert!(queue[0]["fields"]["session_ref"].is_string());
    assert!(
        queue[0]["fields"]["pending_command_count"]
            .as_u64()
            .unwrap()
            >= 1
    );
    true
}

#[test]
fn logging_stop_deadline_worker_failure_and_absence_keep_original_terminal_fields() {
    for (case, code, outcome) in [
        (
            "deadline",
            octarium_api::ErrorCode::DeadlineExceeded,
            "unknown",
        ),
        ("worker", octarium_api::ErrorCode::WorkerFailed, "unknown"),
        ("absent", octarium_api::ErrorCode::NotRunning, "not_running"),
    ] {
        let mut h = Harness::new();
        h.open("PRIVATE_STOP_SENTINEL");
        let id = SessionId::new("PRIVATE_STOP_SENTINEL");
        let generation = h.run_start(&id);
        let logs = tempfile::tempdir().unwrap();
        let guard = octarium_logging::start(
            octarium_logging::LoggingOptions::new()
                .with_directory(logs.path())
                .unwrap()
                .with_stderr(false),
        )
        .unwrap();
        let logger = guard.logger();
        let directory = logger.directory().unwrap().to_path_buf();
        h.service.set_test_logger(logger.clone());
        let deadline = Instant::now() + Duration::from_secs(1);
        h.service
            .stop_generation_until(id.clone(), generation, deadline);
        if case == "deadline" {
            h.service.tick_releases(deadline);
        } else {
            h.service.receive_stop_delivery(super::super::StopDelivery {
                id: id.clone(),
                generation,
                result: Err(octarium_api::BackendError::new(
                    code,
                    "PRIVATE_ERROR_SENTINEL",
                )),
            });
            h.service.tick_releases(Instant::now());
        }
        h.service.log_lifecycle();
        for _ in 0..4 {
            h.service.apply_stop_outcome(RuntimeStopOutcome::Stopped {
                session_id: id.clone(),
                generation,
                code: Some(0),
            });
            h.service.log_lifecycle();
        }
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
        let mut records = Vec::new();
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            if entry.path().extension().is_some_and(|e| e == "jsonl") {
                let text = std::fs::read_to_string(entry.path()).unwrap();
                assert!(!text.contains("PRIVATE_"));
                records.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
        let failed: Vec<_> = records
            .iter()
            .filter(|r| r["event"] == "runtime.stop.failed")
            .collect();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0]["context"]["generation"], generation);
        assert!(failed[0]["context"]["service_ref"].is_string());
        assert!(failed[0]["context"]["session_ref"].is_string());
        assert_eq!(failed[0]["fields"]["outcome"], outcome);
        assert_eq!(
            failed[0]["fields"]["reason"],
            match case {
                "deadline" => "deadline_exceeded",
                "worker" => "worker_failed",
                _ => "unknown",
            }
        );
        assert!(
            !records
                .iter()
                .any(|r| r["event"] == "runtime.stop.completed")
        );
    }
}

#[test]
fn logged_start_attempt_fields_come_from_actual_original_selection_without_extra_start() {
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_filter("octarium=debug")
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let mut h = Harness::new();
    h.service.set_test_logger(logger.clone());
    h.open("PRIVATE_START_FLAGS");
    let id = SessionId::new("PRIVATE_START_FLAGS");
    let selection = RecordedSelection {
        model: Some(octarium_agent_protocol::ModelIdentity {
            provider: "PRIVATE_PROVIDER".into(),
            id: "PRIVATE_MODEL".into(),
        }),
        thinking: Some(octarium_agent_protocol::ThinkingLevel::High),
        ..Default::default()
    };
    h.service.ensure_runtime(&id, selection.clone()).unwrap();
    h.service.ensure_runtime(&id, selection).unwrap();
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut records = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e == "jsonl") {
            let text = std::fs::read_to_string(entry.path()).unwrap();
            assert!(!text.contains("PRIVATE"));
            records.extend(
                text.lines()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
            );
        }
    }
    let starts: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "runtime.start.requested")
        .collect();
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["fields"]["attempt"], 1);
    assert_eq!(starts[0]["fields"]["model_selection_present"], true);
    assert_eq!(starts[0]["fields"]["thinking_selection_present"], true);
    assert_eq!(starts[0]["fields"]["saved_session_present"], false);
    assert_eq!(
        starts[0]["context"],
        serde_json::to_value(crate::instrumentation::start_context(
            &logger,
            &h.service.service,
            &h.service.sessions[&id].workspace,
            &id.0,
            1
        ))
        .unwrap()
    );
}

#[test]
fn original_start_completed_and_retired_disposition_log_actual_attempt_context() {
    for retired in [false, true] {
        let mut h = Harness::new();
        h.open("PRIVATE_START_TERMINAL");
        let id = SessionId::new("PRIVATE_START_TERMINAL");
        let logs = tempfile::tempdir().unwrap();
        let guard = octarium_logging::start(
            octarium_logging::LoggingOptions::new()
                .with_directory(logs.path())
                .unwrap()
                .with_filter("octarium=debug")
                .unwrap()
                .with_stderr(false),
        )
        .unwrap();
        let logger = guard.logger();
        let directory = logger.directory().unwrap().to_path_buf();
        h.service.set_test_logger(logger.clone());
        h.service.ensure_runtime(&id, Default::default()).unwrap();
        if retired {
            h.service.retire_prompt(&id);
        } else {
            h.run_jobs();
            h.service.drain(Duration::from_millis(10));
        }
        h.service.drain(Duration::from_millis(10));
        h.service.drain(Duration::from_millis(10));
        assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
        let mut records = Vec::new();
        for entry in std::fs::read_dir(directory).unwrap().flatten() {
            if entry.path().extension().is_some_and(|e| e == "jsonl") {
                let text = std::fs::read_to_string(entry.path()).unwrap();
                assert!(!text.contains("PRIVATE"));
                records.extend(
                    text.lines()
                        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()),
                );
            }
        }
        assert_eq!(logger.health().invalid_fields(), 0);
        let name = if retired {
            "runtime.request.disposition"
        } else {
            "runtime.start.completed"
        };
        let own: Vec<_> = records.iter().filter(|r| r["event"] == name).collect();
        assert_eq!(own.len(), 1);
        assert_eq!(
            own[0]["context"],
            serde_json::to_value(crate::instrumentation::start_context(
                &logger,
                &h.service.service,
                &h.service.sessions[&id].workspace,
                &id.0,
                1
            ))
            .unwrap()
        );
        assert!(own[0]["context"].get("request_ref").is_none());
        assert_eq!(own[0]["fields"]["phase"], "adoption");
        assert!(own[0]["fields"]["duration_ms"].is_u64());
        if retired {
            assert_eq!(own[0]["fields"]["effect"], "uncertain");
            assert!(own[0]["fields"].get("operation").is_none());
            assert!(own[0]["fields"].get("result").is_none());
            assert!(own[0]["fields"].get("kind").is_none());
        }
        assert_eq!(
            own[0]["fields"]["reason"],
            if retired { "superseded" } else { "none" }
        );
    }
}

#[test]
fn logging_runtime_lifecycle_events_remain_privacy_safe_and_structurally_distinct() {
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_filter("debug")
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let mut h = Harness::new();
    h.service.set_test_logger(logger.clone());
    h.open("PRIVATE_LIFECYCLE_SESSION");
    let id = SessionId::new("PRIVATE_LIFECYCLE_SESSION");
    let g1 = h.run_start(&id);

    // Trigger exit window reconcile log, then route Exited to project loss.
    {
        let mut rt = h.service.runtime_for_test().lock().unwrap();
        rt.running.remove(&id);
        rt.queue_poll(vec![exited(&id, g1)]);
    }
    assert!(matches!(
        h.service.try_release_capture(&id),
        Err(crate::sessions::service::CaptureAttemptError::Draining { .. })
    ));
    let _ = h.service.request_poll();
    h.run_jobs();
    h.service.drain(Duration::from_millis(10));
    for event in h.service.take_events() {
        h.service.route_event(event);
    }

    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut event_names = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e == "jsonl") {
            let text = std::fs::read_to_string(entry.path()).unwrap();
            assert!(!text.contains("PRIVATE_"));
            for line in text.lines() {
                let record: serde_json::Value = serde_json::from_str(line).unwrap();
                if let Some(name) = record["event"].as_str() {
                    event_names.push(name.to_owned());
                }
            }
        }
    }
    for required in [
        "runtime.connection.started",
        "runtime.connection.ready",
        "runtime.ownership.reconciled",
        "runtime.drain.started",
        "runtime.exit.observed",
        "runtime.drain.completed",
        "runtime.exit.projected",
        "runtime.connection.lost",
    ] {
        assert!(
            event_names.iter().any(|name| name == required),
            "expected structured telemetry event {required}, got {event_names:?}"
        );
    }
}
