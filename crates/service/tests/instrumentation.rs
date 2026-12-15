//! Backend-owned evidence tests: they drive real sessions, resources, workers
//! and writers, so the seam they exercise lives in `octarium-telemetry` while the
//! cases stay beside the code that emits them.
#[path = "instrumentation/capture_verifier.rs"]
mod capture_verifier;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use octarium_domain::{RuntimeState, SessionId, SessionSummary};
use octarium_logging::{DiagnosticOptions, DiagnosticScope, Level, LoggingOptions};
use octarium_pi::{
    process::{RuntimeEvent, RuntimeEventKind, RuntimeSupervisor},
    protocol::{DecodedRecord, PiEvent},
};
use octarium_sessions::{
    resource::SessionResource,
    service::{RoutedExecutionEvent, RuntimeService, WorkerSpawner},
};
use octarium_sync::PoisonExt;
fn summary(id: &str) -> SessionSummary {
    SessionSummary {
        id: SessionId::new(id),
        session_file: None,
        workspace_root: "/PRIVATE_PATH_SENTINEL".into(),
        name: Some("PRIVATE_TITLE_SENTINEL".into()),
        name_display: None,
        first_message: None,
        last_activity: 0,
        runtime_state: RuntimeState::Dormant,
        unread_activity: false,
    }
}
fn records(directory: &std::path::Path) -> (String, Vec<serde_json::Value>) {
    let mut text = String::new();
    let mut records = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "log" || e == "jsonl") {
            let data = std::fs::read_to_string(&path).unwrap();
            text.push_str(&data);
            if path.extension().unwrap() == "jsonl" {
                records.extend(
                    data.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
    }
    (text, records)
}
#[test]
fn quiet_info_ten_thousand_unchanged_events_and_duplicate_settlement() {
    let root = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        LoggingOptions::new()
            .with_directory(root.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let directory = guard.logger().directory().unwrap().to_path_buf();
    let logger = guard.logger();
    let mut resource =
        SessionResource::new(summary("PRIVATE_ID_SENTINEL")).with_logger(Some(logger.clone()));
    resource.attach_runtime(1).unwrap();
    resource.apply_session_event((PiEvent::AgentStart).into());
    let producer = octarium_agent_protocol::observation::ObservationProducer::default();
    for _ in 0..10_000 {
        let event = RuntimeEvent {
            observation: producer.observe(octarium_agent_protocol::ObservationOrigin::Stdout),
            session_id: resource.session_id().clone(),
            generation: 1,
            kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(PiEvent::AgentEnd {
                will_retry: false,
            }))),
        };
        assert!(matches!(
            resource.route_runtime_event((event).into()),
            octarium_sessions::resource::RoutedEvent::Applied
        ));
    }
    resource.apply_session_event((PiEvent::AgentSettled).into());
    resource.apply_session_event((PiEvent::AgentSettled).into());
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let (text, records) = records(&directory);
    assert!(!text.contains("PRIVATE_"));
    assert_eq!(
        records
            .iter()
            .filter(|r| r["event"] == "runtime.parent.settled")
            .count(),
        1
    );
    assert_eq!(
        records
            .iter()
            .filter(|r| r["event"] == "runtime.state.changed")
            .count(),
        2
    );
    assert!(
        !records
            .iter()
            .any(|r| r["event"] == "runtime.event.observed")
    );
}
#[cfg(unix)]
#[test]
fn composed_stdout_eof_synthetic_service_resource_routes_keep_producer_identity_and_privacy() {
    for attempt in 0..3 {
        if composed_capture_attempt(attempt) {
            return;
        }
    }
    panic!("three complete actual capture routes failed compatible admission");
}
#[cfg(unix)]
fn composed_capture_attempt(attempt: usize) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().unwrap();
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_filter("warn,octarium=debug")
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let before_health = serde_json::to_value(logger.health()).unwrap();
    let mut expected = Vec::new();
    logger
        .start_diagnostic(
            DiagnosticOptions::new(&[DiagnosticScope::Wire])
                .unwrap()
                .with_level(Level::Trace)
                .unwrap(),
        )
        .unwrap();
    let script = root.path().join("PRIVATE_PATH_SENTINEL");
    std::fs::write(&script, format!(r#"#!/usr/bin/env python3
import sys,json
command=json.loads(sys.stdin.readline())
assert command['type']=='get_state'
print(json.dumps({{'type':'response','id':command['id'],'success':True,'data':{{'sessionId':'PRIVATE_NATIVE_SENTINEL','sessionFile':{}}}}}),flush=True)
print('{{"type":"agent_start"}}',flush=True)
print('{{not-json-PRIVATE_CONTENT_SENTINEL}}',flush=True)
sys.stdout.write('{{"type":"agent_settled"}}')
sys.stdout.flush()
"#, serde_json::json!(root.path().join("native.jsonl")))).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut supervisor = RuntimeSupervisor::new(script);
    supervisor.set_logger(Some(logger.clone()));
    let service_id = octarium_api::ServiceId {
        backend: octarium_api::BackendId::parse("PRIVATE_BACKEND_SENTINEL").unwrap(),
        epoch: 12,
    };
    let workspace = octarium_api::WorkspaceKey {
        backend: service_id.backend.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::parse("PRIVATE_WORKSPACE_SENTINEL")
            .unwrap(),
    };
    let jobs = Arc::new(Mutex::new(VecDeque::new()));
    let mut service = RuntimeService::with_runtime(
        service_id,
        supervisor,
        WorkerSpawner::queued(jobs.clone()),
        root.path().join("sessions"),
    )
    .with_logger(Some(logger.clone()));
    let mut input = summary("PRIVATE_SESSION_SENTINEL");
    input.workspace_root = root.path().to_path_buf();
    service.open(workspace, input.clone()).unwrap();
    service
        .ensure_runtime(&input.id, Default::default())
        .unwrap();
    while let Some(job) = { jobs.lock_or_recover().pop_front() } {
        job();
    }
    service.drain(Duration::from_millis(50));
    let generation = service.generation(&input.id).expect("real start adopted");
    let mut resource = SessionResource::new(input.clone()).with_logger(Some(logger.clone()));
    resource.attach_runtime(generation).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut applied = 0;
    let mut exited = false;
    while !exited {
        while let Some(job) = { jobs.lock_or_recover().pop_front() } {
            job();
        }
        service.drain(Duration::from_millis(50));
        for event in service.take_events() {
            match service.route_event(event) {
                RoutedExecutionEvent::Delivered(event) => {
                    let context = serde_json::to_value(event.observation.context(
                        &logger,
                        &input.id.0,
                        generation,
                    ))
                    .unwrap();
                    expected.push((
                        context.clone(),
                        if event.observation.is_stdout() {
                            "decoded"
                        } else {
                            "created"
                        },
                        "received",
                        "unknown",
                        "unknown",
                    ));
                    let before = octarium_telemetry::state(resource.runtime_state());
                    assert!(matches!(
                        resource.route_runtime_event(*event),
                        octarium_sessions::resource::RoutedEvent::Applied
                    ));
                    expected.push((
                        context,
                        "resource",
                        "applied",
                        before,
                        octarium_telemetry::state(resource.runtime_state()),
                    ));
                    applied += 1;
                }
                RoutedExecutionEvent::Released {
                    observation, code, ..
                } => {
                    let context =
                        serde_json::to_value(observation.context(&logger, &input.id.0, generation))
                            .unwrap();
                    let before = octarium_telemetry::state(resource.runtime_state());
                    resource.note_observed_exit(code, &observation);
                    expected.push((context.clone(), "created", "received", "unknown", "unknown"));
                    expected.push((
                        context,
                        "resource",
                        "applied",
                        before,
                        octarium_telemetry::state(resource.runtime_state()),
                    ));
                    exited = true;
                }
                _ => panic!("live producer unexpectedly rejected"),
            }
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(applied, 3);
    assert!(resource.conversation().timeline.iter().any(|d| matches!(d, octarium_domain::session::conversation::TimelineItem::Diagnostic { message, .. } if message.contains("PRIVATE_CONTENT_SENTINEL"))));
    // Native foreign owner validation runs in the adapter before neutral routing.
    let direct = octarium_agent_protocol::AgentObservation::synthetic();
    resource.route_runtime_event(
        RuntimeEvent {
            observation: direct.clone(),
            session_id: input.id.clone(),
            generation,
            kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(
                PiEvent::SessionLiveness {
                    session_id: "PRIVATE_FOREIGN_SENTINEL".into(),
                    value: octarium_domain::session::subagents::SessionLiveness {
                        active: true,
                        subagents_registered: false,
                    },
                    raw: serde_json::Value::Null,
                },
            ))),
        }
        .into(),
    );
    let direct_context =
        serde_json::to_value(direct.context(&logger, &input.id.0, generation)).unwrap();
    // Explicit stale service and resource guards carry the producer token unchanged.
    let observation = octarium_agent_protocol::AgentObservation::synthetic();
    let stale = RuntimeEvent {
        observation: observation.clone(),
        session_id: input.id.clone(),
        generation: generation + 1,
        kind: RuntimeEventKind::Stderr("PRIVATE_ERROR_SENTINEL".into()),
    };
    assert!(matches!(
        service.route_event((stale.clone()).into()),
        RoutedExecutionEvent::Rejected
    ));
    assert!(matches!(
        resource.route_runtime_event((stale).into()),
        octarium_sessions::resource::RoutedEvent::Rejected(_)
    ));
    assert_eq!(logger.health().invalid_fields(), 0);
    let active = logger.diagnostic_observation();
    assert!(active.active().is_some());
    let shutdown = guard.shutdown(Duration::from_millis(500));
    assert!(shutdown.is_completed());
    let (text, records) = records(&directory);
    assert!(!text.contains("PRIVATE_"));
    let trace: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "runtime.event.observed")
        .collect();
    let stale_context =
        serde_json::to_value(observation.context(&logger, &input.id.0, generation + 1)).unwrap();
    expected.push((
        stale_context.clone(),
        "service",
        "rejected",
        "unknown",
        "unknown",
    ));
    expected.push((stale_context, "resource", "rejected", "unknown", "unknown"));
    // The adapter-rejected synthetic envelope is checked separately.
    let synthetic: Vec<_> = trace
        .iter()
        .filter(|r| {
            r["context"]["observation"]["source"] == "synthetic"
                && r["context"]["generation"] == generation
        })
        .collect();
    for record in &synthetic {
        assert!(matches!(
            record["fields"]["stage"].as_str(),
            Some("created" | "resource")
        ));
        assert_eq!(
            record["fields"]["disposition"],
            if record["fields"]["stage"] == "created" {
                "received"
            } else {
                "rejected"
            }
        );
    }
    expected.push((direct_context, "resource", "rejected", "unknown", "unknown"));
    // Startup identity is decoded by the producer but consumed privately by
    // the adapter. It must have no service/resource delivery stages.
    let handshake: Vec<_> = trace
        .iter()
        .filter(|record| {
            record["fields"]["stage"] == "decoded"
                && !expected.iter().any(|(context, stage, _, _, _)| {
                    *stage == "decoded" && record["context"] == *context
                })
        })
        .collect();
    assert!(
        handshake.len() <= 1,
        "only the startup response may be consumed privately"
    );
    if let Some(record) = handshake.first() {
        expected.push((
            record["context"].clone(),
            "decoded",
            "received",
            "unknown",
            "unknown",
        ));
    }
    let artifacts = std::path::Path::new(
        "/tmp/octarium-logging-instrumentation-dispatch/rework-r6-final/backend-captures",
    )
    .join(logger.run_id());
    std::fs::create_dir_all(&artifacts).unwrap();
    for entry in std::fs::read_dir(&directory).unwrap().flatten() {
        std::fs::copy(entry.path(), artifacts.join(entry.file_name())).unwrap();
    }
    std::fs::write(artifacts.join("evidence.json"),serde_json::to_vec_pretty(&serde_json::json!({"attempt":attempt,"before":before_health,"final":shutdown.health(),"expected":expected})).unwrap()).unwrap();
    let complete = capture_verifier::stages(
        &records,
        &expected,
        &before_health,
        &serde_json::to_value(shutdown.health()).unwrap(),
    );
    assert!(
        !records
            .iter()
            .any(|r| r["event"] == "runtime.work.unexpected_exit")
    );
    assert_eq!(
        records
            .iter()
            .filter(|r| r["event"] == "runtime.process.exited")
            .count(),
        1
    );
    if !complete {
        assert!(!capture_verifier::finish(
            true,
            &before_health,
            &serde_json::to_value(shutdown.health()).unwrap()
        ));
        return false;
    }
    assert_eq!(
        trace
            .iter()
            .filter(|r| r["fields"]["stage"] == "decoded")
            .count(),
        4 // includes the private startup identity response
    );
    assert_eq!(
        synthetic.len(),
        1,
        "only adapter rejection is synthetic; there is no legacy local Pi entrance"
    );
    true
}
#[test]
fn unknown_exit_code_does_not_invent_unexpected_cause() {
    for code in [None, Some(0), Some(-1), Some(127)] {
        let root = tempfile::tempdir().unwrap();
        let guard = octarium_logging::start(
            LoggingOptions::new()
                .with_directory(root.path())
                .unwrap()
                .with_filter("octarium=debug")
                .unwrap()
                .with_stderr(false),
        )
        .unwrap();
        let logger = guard.logger();
        let directory = logger.directory().unwrap().to_path_buf();
        let mut resource =
            SessionResource::new(summary("PRIVATE_ID_SENTINEL")).with_logger(Some(logger));
        resource.attach_runtime(1).unwrap();
        resource.apply_session_event((PiEvent::AgentStart).into());
        resource.note_exit(code);
        resource.note_exit(code);
        assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
        let (text, records) = records(&directory);
        assert!(!text.contains("PRIVATE_"));
        assert_eq!(
            records
                .iter()
                .filter(|r| r["event"] == "runtime.work.interrupted")
                .count(),
            1
        );
        assert!(!records.iter().any(|r| r["level"] == "ERROR"));
    }
}

#[test]
fn scoped_identity_separates_equal_counters_and_filtered_fields_stay_lazy() {
    let root = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        LoggingOptions::new()
            .with_directory(root.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let id = octarium_api::BackendId::parse("PRIVATE_BACKEND_SENTINEL").unwrap();
    let a = octarium_api::RequestId {
        service: octarium_api::ServiceId {
            backend: id.clone(),
            epoch: 1,
        },
        sequence: 1,
    };
    let b = octarium_api::RequestId {
        service: octarium_api::ServiceId {
            backend: id,
            epoch: 2,
        },
        sequence: 1,
    };
    let a = serde_json::to_value(octarium_telemetry::request_context(&logger, &a)).unwrap();
    let b = serde_json::to_value(octarium_telemetry::request_context(&logger, &b)).unwrap();
    assert_ne!(a["request_ref"], b["request_ref"]);
    let first = octarium_agent_protocol::observation::ObservationProducer::default();
    let second = octarium_agent_protocol::observation::ObservationProducer::default();
    let a = serde_json::to_value(first.context(&logger, "PRIVATE_SESSION_SENTINEL", 1)).unwrap();
    let b = serde_json::to_value(second.context(&logger, "PRIVATE_SESSION_SENTINEL", 1)).unwrap();
    assert_ne!(a["runtime_owner_ref"], b["runtime_owner_ref"]);
    assert_ne!(a["session_ref"], b["session_ref"]);
    assert_eq!(
        logger.emit(
            &octarium_agent_protocol::observation::EVENT_OBSERVED,
            &Default::default(),
            |_| panic!("filtered field construction")
        ),
        octarium_logging::EmitOutcome::Filtered
    );
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
}
#[test]
fn bounded_capture_saturation_does_not_change_resource_settlement() {
    let root = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        LoggingOptions::new()
            .with_directory(root.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    logger
        .start_diagnostic(
            DiagnosticOptions::new(&[DiagnosticScope::Wire])
                .unwrap()
                .with_level(Level::Trace)
                .unwrap(),
        )
        .unwrap();
    let mut resource =
        SessionResource::new(summary("PRIVATE_ID_SENTINEL")).with_logger(Some(logger.clone()));
    resource.attach_runtime(1).unwrap();
    resource.apply_session_event((PiEvent::AgentStart).into());
    for _ in 0..10_000 {
        resource.apply_session_event((PiEvent::AgentEnd { will_retry: false }).into());
    }
    resource.apply_session_event((PiEvent::AgentSettled).into());
    assert_eq!(resource.runtime_state(), &RuntimeState::Idle);
    assert!(resource.has_observed_parent_settlement());
    let health = logger.health();
    assert!(health.text().pending() <= 320);
    assert!(health.json().pending() <= 320);
    assert_eq!(health.invalid_fields(), 0);
    let started = Instant::now();
    let _ = guard.shutdown(Duration::from_millis(500));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn direct_synthetic_application_keeps_local_detached_and_closing_semantics() {
    use octarium_domain::session::{conversation::TimelineItem, subagents::SessionLiveness};
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    logger
        .start_diagnostic(
            DiagnosticOptions::new(&[DiagnosticScope::Wire])
                .unwrap()
                .with_level(Level::Trace)
                .unwrap(),
        )
        .unwrap();
    let directory = logger.directory().unwrap().to_path_buf();
    let mut resource =
        SessionResource::new(summary("PRIVATE_ID_SENTINEL")).with_logger(Some(logger.clone()));
    resource.apply_session_event(
        (PiEvent::Diagnostic {
            message: "PRIVATE_DETACHED_SENTINEL".into(),
            origin: octarium_domain::DiagnosticOrigin::Unspecified,
        })
        .into(),
    );
    resource.attach_runtime(1).unwrap();
    if matches!(
        resource.request_close(Instant::now()),
        octarium_domain::session::presentation::CloseRequest::AwaitDecision
    ) {
        resource.confirm_stop_and_close(Instant::now()).unwrap();
    }
    resource.apply_session_event(
        (PiEvent::Diagnostic {
            message: "PRIVATE_CLOSING_SENTINEL".into(),
            origin: octarium_domain::DiagnosticOrigin::Unspecified,
        })
        .into(),
    );
    resource.route_runtime_event(
        RuntimeEvent {
            observation: octarium_agent_protocol::AgentObservation::synthetic(),
            session_id: resource.session_id().clone(),
            generation: 1,
            kind: RuntimeEventKind::Record(DecodedRecord::Event(Box::new(
                PiEvent::SessionLiveness {
                    session_id: "PRIVATE_FOREIGN_SENTINEL".into(),
                    value: SessionLiveness {
                        active: true,
                        subagents_registered: false,
                    },
                    raw: serde_json::Value::Null,
                },
            ))),
        }
        .into(),
    );
    let event = RuntimeEvent {
        observation: octarium_agent_protocol::AgentObservation::synthetic(),
        session_id: resource.session_id().clone(),
        generation: 1,
        kind: RuntimeEventKind::Stderr("PRIVATE_TRANSPORT_SENTINEL".into()),
    };
    assert!(matches!(
        resource.route_runtime_event((event).into()),
        octarium_sessions::resource::RoutedEvent::Rejected(_)
    ));
    let messages: Vec<_> = resource
        .conversation()
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::Diagnostic { message, .. } => Some(message.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        messages,
        ["PRIVATE_DETACHED_SENTINEL", "PRIVATE_CLOSING_SENTINEL"]
    );
    assert!(resource.conversation().session_liveness.is_none());
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let (text, records) = records(&directory);
    assert!(!text.contains("PRIVATE_"));
    let trace: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "runtime.event.observed")
        .collect();
    assert_eq!(
        trace
            .iter()
            .filter(|r| r["fields"]["disposition"] == "applied")
            .count(),
        2
    );
    assert_eq!(
        trace
            .iter()
            .filter(|r| r["fields"]["disposition"] == "rejected")
            .count(),
        2
    );
    assert!(
        !trace
            .iter()
            .any(|r| r["fields"]["stage"] == "decoded" || r["fields"]["stage"] == "service")
    );
    for created in trace.iter().filter(|r| r["fields"]["stage"] == "created") {
        assert_eq!(trace.iter().filter(|r| r["fields"]["stage"] == "resource" && r["context"] == created["context"]).count(), 1);
    }
}

#[test]
fn retry_numeric_and_compaction_flags_are_safe_and_do_not_imply_settlement() {
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_filter("octarium=debug")
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let mut resource =
        SessionResource::new(summary("PRIVATE_SESSION_SENTINEL")).with_logger(Some(logger.clone()));
    resource.attach_runtime(1).unwrap();
    resource.apply_session_event(octarium_domain::session::event::SessionEvent::RetryStart {
        retry: octarium_domain::session::event::RetryInfo {
            attempt: Some(2), max_attempts: Some(4), delay_ms: Some(75),
        },
        // Contradictory native-looking evidence must not select log facts.
        raw: serde_json::json!({"attempt":999,"maxAttempts":999,"delayMs":999,"reason":"PRIVATE_ERROR_SENTINEL"}),
    });
    resource.apply_session_event(
        (PiEvent::CompactionEnd {
            result: None,
            aborted: true,
            will_retry: true,
            error_message: Some("PRIVATE_ERROR_SENTINEL".into()),
            raw: serde_json::Value::Null,
        })
        .into(),
    );
    assert!(!resource.has_observed_parent_settlement());
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let (text, records) = records(&directory);
    assert!(!text.contains("PRIVATE_"));
    let retry = records
        .iter()
        .find(|r| r["event"] == "runtime.retry.scheduled")
        .unwrap();
    assert_eq!(retry["fields"]["attempt"], 2);
    assert_eq!(retry["fields"]["max_attempts"], 4);
    assert_eq!(retry["fields"]["delay_ms"], 75);
    let compact = records
        .iter()
        .find(|r| r["event"] == "runtime.compaction.finished")
        .unwrap();
    assert_eq!(compact["fields"]["aborted"], true);
    assert_eq!(compact["fields"]["will_retry"], true);
    assert_eq!(compact["fields"]["error_present"], true);
}

#[test]
fn diagnosis_snapshots_are_per_owner_coalesced_and_expired_changes_are_not_replayed() {
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let backend = octarium_api::BackendId::parse("PRIVATE_BACKEND_SENTINEL").unwrap();
    let root = tempfile::tempdir().unwrap();
    let make = |epoch| {
        RuntimeService::with_runtime(
            octarium_api::ServiceId {
                backend: backend.clone(),
                epoch,
            },
            RuntimeSupervisor::new("unused"),
            WorkerSpawner::threaded(),
            root.path().into(),
        )
        .with_logger(Some(logger.clone()))
    };
    let mut first = make(1);
    let mut second = make(2);
    logger
        .start_diagnostic(DiagnosticOptions::new(&[DiagnosticScope::Wire]).unwrap())
        .unwrap();
    first.drain(Duration::ZERO);
    second.drain(Duration::ZERO);
    logger
        .start_diagnostic(DiagnosticOptions::new(&[DiagnosticScope::Sessions]).unwrap())
        .unwrap();
    // Rapid reconfiguration is coalesced at next owner pump, never replayed as old scopes.
    logger
        .start_diagnostic(
            DiagnosticOptions::new(&[DiagnosticScope::Sessions, DiagnosticScope::Wire]).unwrap(),
        )
        .unwrap();
    let observation = logger.diagnostic_observation();
    let expected = serde_json::to_value(observation.context()).unwrap();
    for _ in 0..5 {
        first.drain(Duration::ZERO);
        second.drain(Duration::ZERO);
    }
    logger.renew_diagnostic(Duration::from_secs(1)).unwrap();
    first.drain(Duration::ZERO);
    logger.end_diagnostic();
    first.drain(Duration::ZERO);
    second.drain(Duration::ZERO);
    logger
        .start_diagnostic(
            DiagnosticOptions::new(&[DiagnosticScope::Sessions])
                .unwrap()
                .with_duration(Duration::from_secs(1))
                .unwrap(),
        )
        .unwrap();
    std::thread::sleep(Duration::from_millis(1010));
    first.drain(Duration::ZERO);
    second.drain(Duration::ZERO);
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let (text, records) = records(&directory);
    assert!(!text.contains("PRIVATE_"));
    let snapshots: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "diagnostic.runtime_owner.snapshot")
        .collect();
    assert_eq!(snapshots.len(), 2);
    for record in snapshots {
        assert_eq!(record["context"]["operation_id"], expected["operation_id"]);
        assert_eq!(
            record["fields"]["capture_boundary"],
            "next_owner_pump_before_routing"
        );
        assert_eq!(record["fields"]["session_count"], 0);
    }
}

#[test]
fn real_spawn_failure_keeps_safe_phase_and_does_not_claim_process_or_prompt_success() {
    let root = tempfile::tempdir().unwrap();
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_filter("octarium=debug")
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let backend = octarium_api::BackendId::parse("PRIVATE_BACKEND_SENTINEL").unwrap();
    let mut supervisor =
        RuntimeSupervisor::new(root.path().join("PRIVATE_MISSING_EXECUTABLE_SENTINEL"));
    supervisor.set_logger(Some(logger.clone()));
    let jobs = Arc::new(Mutex::new(VecDeque::new()));
    let mut service = RuntimeService::with_runtime(
        octarium_api::ServiceId {
            backend: backend.clone(),
            epoch: 1,
        },
        supervisor,
        WorkerSpawner::queued(jobs.clone()),
        root.path().join("sessions"),
    )
    .with_logger(Some(logger.clone()));
    let mut input = summary("PRIVATE_SESSION_SENTINEL");
    input.workspace_root = root.path().into();
    service
        .open(
            octarium_api::WorkspaceKey {
                backend,
                workspace: octarium_domain::workspace::WorkspaceId::new(),
            },
            input.clone(),
        )
        .unwrap();
    service
        .ensure_runtime(&input.id, Default::default())
        .unwrap();
    while let Some(job) = { jobs.lock_or_recover().pop_front() } {
        job();
    }
    for _ in 0..4 {
        service.drain(Duration::from_millis(10));
    }
    assert!(service.generation(&input.id).is_none());
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let (text, records) = records(&directory);
    assert!(!text.contains("PRIVATE_"));
    let failed: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "runtime.start.failed")
        .collect();
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["fields"]["phase"], "spawn");
    assert_eq!(failed[0]["fields"]["reason"], "io");
    assert!(!records.iter().any(
        |r| r["event"] == "runtime.process.spawned" || r["event"] == "runtime.prompt.delivered"
    ));
}

#[test]
fn actual_retry_recovered_and_compaction_started_have_positive_original_observation() {
    let logs = tempfile::tempdir().unwrap();
    let guard = octarium_logging::start(
        LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_filter("octarium=debug")
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    let mut resource =
        SessionResource::new(summary("PRIVATE_RETRY")).with_logger(Some(logger.clone()));
    resource.attach_runtime(1).unwrap();
    let mut expected = Vec::new();
    for (event, name) in [
        (
            PiEvent::RetryEnd {
                success: true,
                raw: serde_json::Value::Null,
            },
            "runtime.retry.recovered",
        ),
        (
            PiEvent::CompactionStart {
                raw: serde_json::Value::Null,
            },
            "runtime.compaction.started",
        ),
    ] {
        let observation = resource.apply_session_event((event).into());
        expected.push((
            name,
            serde_json::to_value(observation.context(&logger, "PRIVATE_RETRY", 1)).unwrap(),
        ));
    }
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let (text, records) = records(&directory);
    assert!(!text.contains("PRIVATE"));
    for (name, context) in expected {
        let own: Vec<_> = records.iter().filter(|r| r["event"] == name).collect();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0]["context"], context);
        assert!(own[0]["fields"]["before"].is_string());
        assert!(own[0]["fields"]["after"].is_string());
    }
    assert!(!resource.has_observed_parent_settlement());
}
