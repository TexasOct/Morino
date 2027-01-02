use std::time::Duration;

use morino_agent_protocol::{ObservationOrigin, observation::ObservationProducer};
use morino_api::{BackendId, ServiceId, WorkspaceKey};
use morino_domain::workspace::WorkspaceId;
use morino_logging::{IdentityKind, LogContext, LoggingOptions};
use morino_telemetry::{INVENTORY, agent_key_label, service_context};

#[test]
fn inventory_valid() {
    morino_logging::validate_inventory(INVENTORY).unwrap();
}

#[test]
fn canonical_identity_keeps_scope_separation_and_old_observations_after_rebinding() {
    let root = tempfile::tempdir().unwrap();
    let guard = morino_logging::start(
        LoggingOptions::new()
            .with_directory(root.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let service = ServiceId {
        backend: BackendId::parse("PRIVATE_backend").unwrap(),
        epoch: 1,
    };
    let workspace = WorkspaceKey {
        backend: service.backend.clone(),
        workspace: WorkspaceId::parse("PRIVATE_workspace").unwrap(),
    };
    let session = "PRIVATE_session";
    let canonical = service_context(&logger, &service, Some(&workspace), Some(session));
    let operation = logger
        .reference(IdentityKind::Operation, None, "PRIVATE_operation")
        .unwrap();
    let decorated = canonical
        .clone()
        .with_reference(IdentityKind::Operation, operation)
        .with_generation(42);
    assert_eq!(decorated.session_identity(), canonical);
    let producer = ObservationProducer::default().with_session_identity(&decorated);
    let old = producer.observe(ObservationOrigin::Stdout);
    let original = old.context(&logger, session, 7);
    let second = ObservationProducer::default().with_session_identity(&canonical);
    let first = serde_json::to_value(producer.context(&logger, session, 7)).unwrap();
    let second = serde_json::to_value(second.context(&logger, session, 7)).unwrap();
    assert_eq!(first["session_ref"], second["session_ref"]);
    assert_ne!(first["runtime_owner_ref"], second["runtime_owner_ref"]);
    assert!(first.get("operation_id").is_none());
    for replacement in [
        service_context(
            &logger,
            &ServiceId {
                epoch: 2,
                ..service.clone()
            },
            Some(&workspace),
            Some(session),
        ),
        service_context(
            &logger,
            &service,
            Some(&WorkspaceKey {
                workspace: WorkspaceId::parse("PRIVATE_other_workspace").unwrap(),
                ..workspace.clone()
            }),
            Some(session),
        ),
        service_context(
            &logger,
            &service,
            Some(&workspace),
            Some("PRIVATE_other_session"),
        ),
    ] {
        assert_ne!(canonical.session_ref(), replacement.session_ref());
        let replacement = producer
            .clone()
            .with_session_identity(&replacement)
            .observe(ObservationOrigin::Stdout);
        let current = serde_json::to_value(replacement.context(&logger, session, 8)).unwrap();
        let original_json = serde_json::to_value(&original).unwrap();
        assert_ne!(current["session_ref"], original_json["session_ref"]);
        assert_eq!(
            current["runtime_owner_ref"],
            original_json["runtime_owner_ref"]
        );
        assert!(
            current["observation"]["event_seq"].as_u64().unwrap()
                > original_json["observation"]["event_seq"].as_u64().unwrap()
        );
        assert_eq!(
            old.context(&logger, "PRIVATE_replacement_argument", 7),
            original
        );
    }
    let unbound = ObservationProducer::default().with_session_identity(&LogContext::new());
    assert!(unbound.context(&logger, session, 7).session_ref().is_some());
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
}

#[test]
fn lifecycle_telemetry_inventory_registers_all_diagnostic_specs_and_agent_labels() {
    assert_eq!(agent_key_label("pi"), "pi");
    assert_eq!(agent_key_label("codex"), "codex");
    assert_eq!(agent_key_label("claude"), "claude");
    assert_eq!(agent_key_label("agy"), "antigravity_acp");
    assert_eq!(agent_key_label("custom-acp"), "acp");
    for expected in [
        "runtime.connection.started",
        "runtime.connection.ready",
        "runtime.connection.lost",
        "runtime.exit.observed",
        "runtime.exit.projected",
        "runtime.drain.started",
        "runtime.drain.completed",
        "runtime.drain.timeout",
        "runtime.ownership.reconciled",
        "runtime.ownership.replaced",
        "runtime.recovery.started",
        "runtime.recovery.completed",
        "runtime.recovery.failed",
        "runtime.backpressure.exceeded",
        "runtime.operation.unknown_outcome",
        "sync.stall.detected",
        "sync.recovery.completed",
        "sync.catchup.result",
        "sync.coalesce.batch",
        "sync.backlog.sampled",
        "sync.intent.outcome",
    ] {
        assert!(
            INVENTORY.iter().any(|spec| spec.name() == expected),
            "missing telemetry spec: {expected}"
        );
    }
}

#[test]
fn sync_resilience_telemetry_emits_structured_json_and_tracks_counters() {
    use morino_telemetry::sync::{
        SyncTelemetryCounters, record_backlog_sampled, record_catchup_result,
        record_coalesce_batch, record_intent_outcome, record_recovery_completed,
        record_stall_detected,
    };

    let counters = SyncTelemetryCounters::new();
    assert_eq!(counters.snapshot().catchup_hit_rate(), None);

    let root = tempfile::tempdir().unwrap();
    let guard = morino_logging::start(
        LoggingOptions::new()
            .with_directory(root.path())
            .unwrap()
            .with_filter("debug")
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();

    record_stall_detected(&counters, Some(&logger), "heartbeat", "suspect", 2, 0);
    record_recovery_completed(&counters, Some(&logger), "system_wake", "recovered", 120, 1);
    record_catchup_result(
        &counters,
        Some(&logger),
        "live_baseline",
        "hit",
        "none",
        4,
        3,
    );
    record_catchup_result(
        &counters,
        Some(&logger),
        "live_baseline",
        "hit",
        "none",
        2,
        2,
    );
    record_catchup_result(
        &counters,
        Some(&logger),
        "history_after",
        "hit",
        "none",
        10,
        5,
    );
    record_catchup_result(
        &counters,
        Some(&logger),
        "live_baseline",
        "fallback",
        "epoch_mismatch",
        0,
        4,
    );
    record_coalesce_batch(
        &counters,
        Some(&logger),
        "session_detail",
        "background",
        "window",
        7,
        6,
        1,
        350,
    );
    record_backlog_sampled(
        &counters,
        Some(&logger),
        "daemon_writer",
        "background",
        12,
        524_288,
        524_288,
    );
    record_intent_outcome(&counters, Some(&logger), "command", "admit", "fresh");
    record_intent_outcome(
        &counters,
        Some(&logger),
        "command",
        "admit",
        "dedup_replayed",
    );
    record_intent_outcome(&counters, Some(&logger), "git", "admit", "conflict");
    record_intent_outcome(
        &counters,
        Some(&logger),
        "file_access",
        "lookup",
        "completed",
    );
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());

    let snap = counters.snapshot();
    assert_eq!(snap.stall_detections, 1);
    assert_eq!(snap.recoveries_completed, 1);
    assert_eq!(snap.recovery_duration_max_ms, 120);
    assert_eq!(snap.catchup_hits, 3);
    assert_eq!(snap.catchup_fallbacks, 1);
    assert!((snap.catchup_hit_rate().unwrap() - 0.75).abs() < 1e-9);
    assert_eq!(snap.coalesce_batches, 1);
    assert_eq!(snap.coalesce_collapsed_events, 7);
    assert_eq!(snap.coalesce_overwritten_dropped, 6);
    assert_eq!(snap.backlog_high_watermark_bytes, 524_288);
    assert_eq!(snap.intent_fresh, 1);
    assert_eq!(snap.intent_dedup_hits, 1);
    assert_eq!(snap.intent_conflicts, 1);
    assert_eq!(snap.intent_lookups, 1);

    let mut combined = String::new();
    let mut stack = vec![root.path().to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|s| s.to_str()) == Some("jsonl")
                || path.extension().and_then(|s| s.to_str()) == Some("log")
            {
                combined.push_str(&std::fs::read_to_string(path).unwrap());
            }
        }
    }
    for expected in [
        "sync.stall.detected",
        "sync.recovery.completed",
        "sync.catchup.result",
        "sync.coalesce.batch",
        "sync.backlog.sampled",
        "sync.intent.outcome",
    ] {
        assert!(
            combined.contains(expected),
            "expected {expected} in emitted log output, got: {combined}"
        );
    }
}
