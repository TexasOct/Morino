//! Daily-output regressions through original Backend receipts and real subprocesses.
use std::time::Instant;

use octarium_logging::{
    LogContext, LogScope, Logger, LoggingGuard, LoggingOptions, OperationOrigin,
};
use serde_json::Value;

use super::*;
use crate::backend::allocate_service_id;

fn capture(filter: &str) -> (tempfile::TempDir, LoggingGuard, Logger, PathBuf) {
    let logs = tempdir().unwrap();
    let guard = octarium_logging::start(
        LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_filter(filter)
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    (logs, guard, logger, directory)
}

fn records(directory: PathBuf) -> Vec<Value> {
    fs::read_dir(directory)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
        .flat_map(|entry| {
            let text = fs::read_to_string(entry.path()).unwrap();
            assert!(!text.contains("PRIVATE"));
            text.lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect::<Vec<_>>()
        })
        .collect()
}

#[test]
fn restore_origin_survives_deferred_completion_user_open_stays_info_and_errors_remain() {
    for filter in ["octarium=debug", "octarium=info"] {
        let (_logs, guard, logger, directory) = capture(filter);
        let mut h = harness();
        h.worker
            .state
            .services
            .runtime
            .set_test_logger(logger.clone());
        let scope =
            LogScope::new(logger.clone(), LogContext::new()).with_origin(OperationOrigin::Restore);
        let restored = scope.run(|| {
            h.backend
                .command(Command::OpenSession {
                    session: h.session_key("PRIVATE_restored"),
                })
                .unwrap()
        });
        assert!(LogScope::capture().is_none());
        h.worker.run_once();
        assert!(matches!(
            restored.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
        ));
        let manual = h
            .backend
            .command(Command::OpenSession {
                session: h.session_key("PRIVATE_manual"),
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(
            manual.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
        ));
        let failed_key = h.session_key("PRIVATE_failed");
        h.saved_fixture(&failed_key.session.0);
        let failed = scope.run(|| {
            h.backend
                .command(Command::OpenSession {
                    session: failed_key,
                })
                .unwrap()
        });
        h.worker.inner.run_once();
        assert!(matches!(failed.try_poll().unwrap(), RequestPoll::Pending));
        h.worker.invalidate_workspace_opening(&h.workspace.clone());
        assert!(matches!(
            failed.try_poll().unwrap(),
            RequestPoll::Ready(Err(_))
        ));
        for _ in 0..3 {
            h.worker.pump();
            let _ = restored.try_poll().unwrap();
            let _ = manual.try_poll().unwrap();
            let _ = failed.try_poll().unwrap();
        }
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
        let records = records(directory);
        for (request, event, level, count) in [
            (
                restored.id(),
                "runtime.session.restored",
                "DEBUG",
                usize::from(filter.ends_with("debug")),
            ),
            (manual.id(), "runtime.operation.completed", "INFO", 1),
            (failed.id(), "runtime.operation.failed", "ERROR", 1),
        ] {
            let context =
                serde_json::to_value(octarium_telemetry::request_context(&logger, request))
                    .unwrap();
            let own: Vec<_> = records
                .iter()
                .filter(|r| r["context"]["request_ref"] == context["request_ref"])
                .collect();
            assert_eq!(own.len(), count, "{filter}: {own:?}");
            if let Some(record) = own.first() {
                assert_eq!(record["event"], event);
                assert_eq!(record["level"], level);
                assert_eq!(record["fields"]["operation"], "open_session");
                assert!(record["fields"]["duration_ms"].is_u64());
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn actual_backend_process_prompt_local_and_observed_states_share_canonical_session_identity() {
    use std::os::unix::fs::PermissionsExt;
    let h = harness();
    let (_logs, guard, logger, directory) = capture("octarium=debug");
    let script = h._dir.path().join("PRIVATE_runtime");
    // Read barriers prevent EOF or eager events from racing generation adoption.
    // The protocol id is parsed from each real serialized command, not guessed.
    fs::write(&script, r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  kind=$(printf '%s' "$line" | /usr/bin/sed -n 's/.*"type":"\([^"]*\)".*/\1/p')
  case "$kind" in
    get_state) data='{"sessionId":"PRIVATE_daily","sessionFile":"/tmp/octarium-daily-native.jsonl","model":{"provider":"p","id":"m","name":"Model","reasoning":true},"thinkingLevel":"high"}';;
    get_available_thinking_levels) data='{"levels":["off","low","high"]}';;
    get_entries) data='{"entries":[],"leafId":null}';;
    prompt) data='{}';;
    abort) printf '%s\n' '{"type":"agent_settled"}'; data='{}';;
    *) data='{}';;
  esac
  printf '{"type":"response","id":"%s","command":"%s","success":true,"data":%s}\n' "$id" "$kind" "$data"
  if [ "$kind" = prompt ]; then printf '%s\n' '{"type":"agent_start"}'; fi
done
"#).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    let service = allocate_service_id(h.workspace.backend.clone());
    let mut supervisor = octarium_pi::process::RuntimeSupervisor::new(&script);
    supervisor.set_logger(Some(logger.clone()));
    let runtime = RuntimeService::with_runtime(
        service,
        supervisor,
        WorkerSpawner::queued(h.jobs.clone()),
        h._dir.path().join("sessions"),
    )
    .with_logger(Some(logger.clone()));
    let registry = h.worker.state.services.registry.clone();
    let files = FileServiceAdapter::new(
        WorkspaceService::for_workspace(&h.project_root, h.workspace.workspace.clone()).unwrap(),
        h.workspace.clone(),
    );
    let config = LocalBackendConfig {
        backend_id: h.workspace.backend.clone(),
        workspace: h.workspace.clone(),
        capabilities: h.backend.capabilities(),
        offline_reader: Arc::new(|_: &Path| Ok(read_test_offline_settings())),
    };
    let (backend, mut worker) = LocalBackend::new(config, runtime, files, registry);
    let key = h.session_key("PRIVATE_daily");
    let opened = backend
        .command(Command::OpenSession {
            session: key.clone(),
        })
        .unwrap();
    worker.run_once();
    let deadline = Instant::now() + Duration::from_secs(10);
    while matches!(opened.try_poll().unwrap(), RequestPoll::Pending) {
        h.run_jobs();
        worker.pump();
        assert!(Instant::now() < deadline, "opening must settle");
        std::thread::yield_now();
    }
    assert!(matches!(
        opened.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::SessionOpened(_)))
    ));
    let prompt = backend
        .command(Command::Prompt {
            session: key.clone(),
            text: "PRIVATE_prompt".into(),
            mode: octarium_api::commands::PromptMode::Prompt,
        })
        .unwrap();
    worker.run_once();
    while !matches!(
        worker.state.sessions.sessions[&key.session].runtime_state(),
        octarium_domain::RuntimeState::Running
    ) {
        h.run_jobs();
        worker.pump();
        assert!(
            Instant::now() < deadline,
            "real prompt must start: {:?}",
            prompt.try_poll()
        );
        std::thread::yield_now();
    }
    let RequestPoll::Ready(Ok(CommandResult::Delivered(receipt))) = prompt.try_poll().unwrap()
    else {
        panic!("original delivered receipt");
    };
    worker
        .state
        .services
        .runtime
        .send_command(
            &key.session,
            octarium_pi::agent::commands::intent_from_command(serde_json::json!({"type":"abort"}))
                .unwrap(),
        )
        .unwrap();
    while !worker.state.sessions.sessions[&key.session].has_observed_parent_settlement() {
        h.run_jobs();
        worker.pump();
        assert!(Instant::now() < deadline, "real parent must settle");
        std::thread::yield_now();
    }
    let expected = serde_json::to_value(octarium_telemetry::service_context(
        &logger,
        &receipt.lease.service,
        Some(&key.workspace),
        Some(&key.session.0),
    ))
    .unwrap();
    assert!(matches!(
        worker
            .state
            .services
            .runtime
            .test_runtime()
            .lock()
            .unwrap()
            .stop(&key.session, Duration::from_secs(1)),
        octarium_pi::process::RuntimeStopOutcome::Stopped { .. }
    ));
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let records = records(directory);
    for event in [
        "runtime.process.spawned",
        "runtime.state.changed",
        "runtime.prompt.delivered",
        "runtime.parent.settled",
    ] {
        let own: Vec<_> = records.iter().filter(|r| r["event"] == event).collect();
        assert!(!own.is_empty(), "missing {event}");
        for record in own {
            for field in ["service_ref", "workspace_ref", "session_ref"] {
                assert_eq!(
                    record["context"][field], expected[field],
                    "{event}: {field}"
                );
            }
        }
    }
    let states: Vec<_> = records
        .iter()
        .filter(|r| r["event"] == "runtime.state.changed")
        .collect();
    assert!(states.iter().any(|r| r["fields"]["after"] == "starting"));
    assert!(states.iter().any(|r| r["fields"]["after"] == "running"));
    let delivered = records
        .iter()
        .find(|r| r["event"] == "runtime.prompt.delivered")
        .unwrap();
    assert_eq!(
        delivered["context"],
        serde_json::to_value(octarium_telemetry::delivered_context(&logger, &receipt)).unwrap()
    );
    let spawn = records
        .iter()
        .find(|r| r["event"] == "runtime.process.spawned")
        .unwrap();
    let local = states
        .iter()
        .find(|r| r["fields"]["after"] == "starting")
        .unwrap();
    assert_ne!(
        spawn["context"]["runtime_owner_ref"],
        local["context"]["runtime_owner_ref"]
    );
}
