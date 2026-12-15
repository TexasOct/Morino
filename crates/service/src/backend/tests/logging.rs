use octarium_api::CommandResult;

use super::*;
mod daily;
#[test]
fn original_prompt_supersession_cancel_late_and_cached_polls_emit_once() {
    let logs = tempdir().unwrap();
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
    let mut h = harness();
    h.worker
        .state
        .services
        .runtime
        .set_test_logger(logger.clone());
    let key = open_and_attach(&mut h, "PRIVATE_SESSION_SENTINEL");
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let submit = |text: &str| Command::Prompt {
        session: key.clone(),
        text: text.into(),
        mode: octarium_api::commands::PromptMode::Prompt,
    };
    let first = h
        .backend
        .command(submit("PRIVATE_CONTENT_SENTINEL_1"))
        .unwrap();
    h.worker.inner.run_once();
    std::thread::sleep(Duration::from_millis(12));
    let second = h
        .backend
        .command(submit("PRIVATE_CONTENT_SENTINEL_2"))
        .unwrap();
    h.worker.inner.run_once();
    assert!(
        matches!(first.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Cancelled)
    );
    drop(held);
    h.drain_runtime();
    assert!(matches!(
        second.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    // A losing late completion cannot emit another original terminal record.
    let completion = h
        .backend
        .lock_command_completions()
        .get(second.id())
        .unwrap()
        .clone();
    h.worker.finish_prompt_observer(
        completion,
        Err(octarium_api::BackendError::new(
            ErrorCode::WorkerFailed,
            "PRIVATE_ERROR_SENTINEL",
        )),
    );
    for _ in 0..20 {
        let _ = second.try_poll().unwrap();
        h.worker.pump();
    }
    let cancelled = h
        .backend
        .command(submit("PRIVATE_CONTENT_SENTINEL_CANCELLED"))
        .unwrap();
    assert_eq!(
        h.backend.cancel(cancelled.id()).unwrap(),
        Cancellation::CancelledBeforeExecution
    );
    h.worker.inner.run_once();
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut data = String::new();
    let mut records = Vec::new();
    for entry in fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "log" || e == "jsonl") {
            let text = fs::read_to_string(&path).unwrap();
            data.push_str(&text);
            if path.extension().unwrap() == "jsonl" {
                records.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
    }
    assert!(!data.contains("PRIVATE_"));
    for (request, event) in [
        (first.id(), "runtime.prompt.superseded"),
        (second.id(), "runtime.prompt.delivered"),
    ] {
        let context =
            serde_json::to_value(crate::instrumentation::request_context(&logger, request))
                .unwrap();
        let terminal: Vec<_> = records
            .iter()
            .filter(|r| {
                r["context"]["request_ref"] == context["request_ref"] && r["event"] == event
            })
            .collect();
        assert_eq!(terminal.len(), 1);
        assert_eq!(
            terminal[0]["context"]["request_ref"],
            context["request_ref"]
        );
        assert_eq!(
            terminal[0]["context"]["operation_id"],
            context["operation_id"]
        );
        if event == "runtime.prompt.delivered" {
            let RequestPoll::Ready(Ok(CommandResult::Delivered(receipt))) =
                second.try_poll().unwrap()
            else {
                panic!("original receipt unavailable");
            };
            assert_eq!(
                terminal[0]["context"],
                serde_json::to_value(crate::instrumentation::delivered_context(&logger, &receipt))
                    .unwrap()
            );
        } else {
            assert_eq!(terminal[0]["context"], context);
            assert_eq!(terminal[0]["fields"]["phase"], "transport_admission");
            assert_eq!(terminal[0]["fields"]["operation"], "prompt");
            assert_eq!(terminal[0]["fields"]["result"], "failed");
            assert!(terminal[0]["fields"]["duration_ms"].as_u64().unwrap() >= 12);
        }
    }
    assert!(
        !records
            .iter()
            .any(|r| r["event"] == "runtime.prompt.delivery_failed")
    );
    let context = serde_json::to_value(crate::instrumentation::request_context(
        &logger,
        cancelled.id(),
    ))
    .unwrap();
    assert_eq!(
        records
            .iter()
            .filter(|r| r["event"] == "runtime.request.disposition"
                && r["context"]["request_ref"] == context["request_ref"])
            .count(),
        1
    );
}

#[test]
fn ensure_runtime_original_outcomes_never_claim_prompt_delivery_and_keep_exact_lease() {
    let logs = tempdir().unwrap();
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
    let mut h = harness();
    h.worker
        .state
        .services
        .runtime
        .set_test_logger(logger.clone());
    let key = open_and_attach(&mut h, "PRIVATE_ENSURE_SENTINEL");
    let first = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    let duplicate = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    h.drain_runtime();
    let RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease })) =
        first.try_poll().unwrap()
    else {
        panic!("public ensure success");
    };
    assert!(
        matches!(duplicate.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::RuntimeAttached { lease: ref actual })) if actual == &lease)
    );
    let missing = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: h.session_key("PRIVATE_NOT_OPEN_SENTINEL"),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        missing.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    let cancelled = h
        .backend
        .command(Command::EnsureSessionRuntime { session: key })
        .unwrap();
    assert_eq!(
        h.backend.cancel(cancelled.id()).unwrap(),
        Cancellation::CancelledBeforeExecution
    );
    h.worker.run_once();
    let completion = h
        .backend
        .lock_command_completions()
        .get(first.id())
        .unwrap()
        .clone();
    // A real late duplicate cannot replace the original result or create prompt evidence.
    h.worker.advance_runtime_intents();
    assert!(
        !completion
            .complete(Err(octarium_api::BackendError::new(
                ErrorCode::WorkerFailed,
                "PRIVATE_LATE_SENTINEL"
            )))
            .unwrap()
    );
    for _ in 0..5 {
        h.worker.pump();
    }
    assert_eq!(logger.health().invalid_fields(), 0);
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut records = Vec::new();
    for entry in fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl" || e == "log") {
            let text = fs::read_to_string(&path).unwrap();
            assert!(!text.contains("PRIVATE_"));
            if path.extension().unwrap() == "jsonl" {
                records.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
    }
    let ids = [&first, &duplicate, &missing, &cancelled].map(|request| {
        serde_json::to_value(crate::instrumentation::request_context(
            &logger,
            request.id(),
        ))
        .unwrap()["request_ref"]
            .clone()
    });
    assert!(!records.iter().any(|r| {
        ids.contains(&r["context"]["request_ref"])
            && r["event"]
                .as_str()
                .is_some_and(|event| event.starts_with("runtime.prompt."))
    }));
    for request in [&first, &duplicate] {
        let context = serde_json::to_value(crate::instrumentation::request_context(
            &logger,
            request.id(),
        ))
        .unwrap();
        let terminal: Vec<_> = records
            .iter()
            .filter(|r| {
                r["context"]["request_ref"] == context["request_ref"]
                    && r["event"] == "runtime.operation.completed"
            })
            .collect();
        assert_eq!(terminal.len(), 1);
        assert_eq!(
            terminal[0]["context"],
            serde_json::to_value(crate::instrumentation::attached_context(
                &logger,
                request.id(),
                &lease
            ))
            .unwrap()
        );
        assert_eq!(terminal[0]["context"]["generation"], lease.generation);
        assert!(terminal[0]["context"]["workspace_ref"].is_string());
        assert!(terminal[0]["context"]["session_ref"].is_string());
        assert_eq!(terminal[0]["fields"]["kind"], "runtime_attachment");
        assert_eq!(terminal[0]["fields"]["phase"], "attachment");
    }
}

#[test]
fn terminal_deferred_command_timings_do_not_exhaust_capacity_or_starve_later_prompt() {
    let mut h = harness();
    let key = h.session_key("PRIVATE_TIMING_SENTINEL");
    h.worker.open_session(key.clone()).unwrap();
    // Real dormant refresh uses deferred opening completion, not immediate apply_command.
    for _ in 0..(crate::OUTCOME_CAPACITY + 8) {
        let request = h
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent: octarium_api::commands::SettingsIntent::Refresh,
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Ready(_)));
        assert!(
            h.backend.inner.command_started.lock().unwrap().is_empty(),
            "terminal deferred read must release timing custody"
        );
    }
    let logs = tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    h.worker
        .state
        .services
        .runtime
        .set_test_logger(logger.clone());
    let key = open_and_attach(&mut h, "PRIVATE_TIMED_PROMPT_SENTINEL");
    let prompt = h
        .backend
        .command(Command::Prompt {
            session: key,
            text: "PRIVATE_CONTENT_SENTINEL".into(),
            mode: octarium_api::commands::PromptMode::Prompt,
        })
        .unwrap();
    h.worker.run_once();
    h.drain_runtime();
    assert!(matches!(
        prompt.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(h.backend.inner.command_started.lock().unwrap().is_empty());
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut records = Vec::new();
    for entry in fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl") {
            records.extend(
                fs::read_to_string(path)
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
            );
        }
    }
    let delivered = records
        .iter()
        .find(|r| r["event"] == "runtime.prompt.delivered")
        .unwrap();
    assert!(delivered["fields"]["duration_ms"].is_u64());
}

#[test]
fn timing_custody_cancellation_and_quiet_attached_refresh_are_terminal_not_lru_eviction() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "PRIVATE_TIMING_CANCEL_SENTINEL");
    let live = h
        .backend
        .command(Command::Settings {
            session: key.clone(),
            intent: octarium_api::commands::SettingsIntent::Refresh,
        })
        .unwrap();
    for _ in 0..(crate::OUTCOME_CAPACITY + 8) {
        let cancelled = h
            .backend
            .command(Command::Settings {
                session: key.clone(),
                intent: octarium_api::commands::SettingsIntent::Refresh,
            })
            .unwrap();
        assert_eq!(
            h.backend.cancel(cancelled.id()).unwrap(),
            Cancellation::CancelledBeforeExecution
        );
        h.worker.run_once();
    }
    assert!(matches!(
        live.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(h.backend.inner.command_started.lock().unwrap().is_empty());
    let mut h = harness();
    let key = open_and_attach(&mut h, "PRIVATE_ATTACHED_READ_SENTINEL");
    h.settle_attached_settings(&key);
    let logs = tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    h.worker
        .state
        .services
        .runtime
        .set_test_logger(logger.clone());
    let request = h
        .backend
        .command(Command::Settings {
            session: key,
            intent: octarium_api::commands::SettingsIntent::Refresh,
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Ok(_))
    ));
    assert!(h.backend.inner.command_started.lock().unwrap().is_empty());
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let context = serde_json::to_value(crate::instrumentation::request_context(
        &logger,
        request.id(),
    ))
    .unwrap();
    for entry in fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl") {
            for line in fs::read_to_string(path).unwrap().lines() {
                let record: serde_json::Value = serde_json::from_str(line).unwrap();
                assert!(
                    !(record["level"] == "INFO"
                        && record["context"]["request_ref"] == context["request_ref"]),
                    "read refresh must stay quiet"
                );
            }
        }
    }
}

#[test]
fn ensure_runtime_actual_start_failure_has_original_operation_not_prompt_failure() {
    let mut h = harness();
    let key = h.session_key("PRIVATE_ENSURE_START_FAILURE");
    h.worker.open_session(key.clone()).unwrap();
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .start_error = Some("PRIVATE_NATIVE_ERROR_SENTINEL".into());
    let logs = tempdir().unwrap();
    let guard = octarium_logging::start(
        octarium_logging::LoggingOptions::new()
            .with_directory(logs.path())
            .unwrap()
            .with_stderr(false),
    )
    .unwrap();
    let logger = guard.logger();
    let directory = logger.directory().unwrap().to_path_buf();
    h.worker
        .state
        .services
        .runtime
        .set_test_logger(logger.clone());
    let request = h
        .backend
        .command(Command::EnsureSessionRuntime { session: key })
        .unwrap();
    h.worker.run_once();
    h.drain_runtime();
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let context = serde_json::to_value(crate::instrumentation::request_context(
        &logger,
        request.id(),
    ))
    .unwrap();
    let mut records = Vec::new();
    for entry in fs::read_dir(directory).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "jsonl" || e == "log") {
            let text = fs::read_to_string(&path).unwrap();
            assert!(!text.contains("PRIVATE_"));
            if path.extension().unwrap() == "jsonl" {
                records.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
    }
    let own: Vec<_> = records
        .iter()
        .filter(|r| r["context"]["request_ref"] == context["request_ref"])
        .collect();
    assert_eq!(
        own.iter()
            .filter(|r| r["event"] == "runtime.operation.failed")
            .count(),
        1
    );
    assert!(
        !own.iter()
            .any(|r| r["event"].as_str().unwrap().starts_with("runtime.prompt."))
    );
}

#[test]
fn runtime_intent_retirement_releases_timing_without_fabricating_prompt_failure() {
    let mut h = harness();
    let key = h.session_key("timing-retirement");
    h.worker.open_session(key.clone()).unwrap();
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let request = h
        .backend
        .command(Command::EnsureSessionRuntime { session: key })
        .unwrap();
    h.worker.inner.run_once();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.backend.inner.command_started.lock().unwrap().len(), 1);
    h.worker.begin_retirement();
    assert!(
        matches!(request.try_poll().unwrap(),RequestPoll::Ready(Err(error))if error.code==ErrorCode::Closed)
    );
    assert!(h.backend.inner.command_started.lock().unwrap().is_empty());
    drop(held);
}

#[test]
fn original_deferred_attachment_retirement_and_no_effect_refusal_emit_once() {
    let logs = tempdir().unwrap();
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
    let mut h = harness();
    h.worker
        .state
        .services
        .runtime
        .set_test_logger(logger.clone());
    let key = h.session_key("PRIVATE_DEFERRED");
    h.worker.open_session(key.clone()).unwrap();
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let request = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
    std::thread::sleep(Duration::from_millis(12));
    h.worker.retire_runtime_intents();
    h.worker.retire_runtime_intents();
    assert!(
        matches!(request.try_poll().unwrap(),RequestPoll::Ready(Err(error))if error.code==ErrorCode::Closed)
    );
    drop(held);
    h.drain_runtime();
    let cancel = h
        .backend
        .command(Command::EnsureSessionRuntime {
            session: key.clone(),
        })
        .unwrap();
    h.backend.cancel(cancel.id()).unwrap();
    h.worker.run_once();
    let refusal = h
        .backend
        .command(Command::PrepareSessionCloseAtBy {
            session: key,
            incarnation: 1,
            lease: None,
            admission_deadline: std::time::Instant::now() - Duration::from_millis(1),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        refusal.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    assert!(h.backend.inner.command_started.lock().unwrap().is_empty());
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let mut records = Vec::new();
    for entry in fs::read_dir(directory).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e == "jsonl") {
            let text = fs::read_to_string(entry.path()).unwrap();
            assert!(!text.contains("PRIVATE"));
            records.extend(
                text.lines()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
            );
        }
    }
    for (request, event, effect) in [
        (&request, "runtime.operation.failed", "uncertain"),
        (&cancel, "runtime.request.disposition", "none"),
        (&refusal, "runtime.operation.failed", "none"),
    ] {
        let context = serde_json::to_value(crate::instrumentation::request_context(
            &logger,
            request.id(),
        ))
        .unwrap();
        let own: Vec<_> = records
            .iter()
            .filter(|r| {
                r["event"] == event && r["context"]["request_ref"] == context["request_ref"]
            })
            .collect();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0]["fields"]["effect"], effect);
        assert_eq!(
            own[0]["fields"]["phase"],
            if effect == "none" {
                "admission"
            } else {
                "attachment"
            }
        );
        assert_eq!(own[0]["fields"]["result"], "failed");
        assert!(own[0]["fields"]["operation"].is_string());
        assert!(own[0]["fields"]["duration_ms"].is_u64());
    }
}

#[test]
fn actual_response_guards_keep_finite_reason_command_and_original_observation() {
    for cause in [
        "missing_id",
        "unowned_request",
        "runtime_crashed",
        "native_correlation",
        "queue_correlation",
        "discovery_correlation",
    ] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "PRIVATE_GUARD");
        h.settle_attached_settings(&key);
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let prompt = h.issued("prompt");
        h.reply(
            &key,
            lease.generation,
            &prompt,
            true,
            Some(serde_json::json!({"disposition":"started"})),
        );
        h.worker
            .state
            .sessions
            .sessions
            .get_mut(&key.session)
            .unwrap()
            .set_runtime_state(crate::domain::RuntimeState::Idle);
        eprintln!("guard case {cause}");
        let request = match cause {
            "native_correlation" => {
                h.backend
                    .command(Command::CompactSession {
                        lease: lease.clone(),
                        custom_instructions: None,
                    })
                    .unwrap();
                h.worker.run_once();
                Some(h.issued("compact"))
            }
            "queue_correlation" => {
                h.backend
                    .command(Command::ClearQueue {
                        lease: lease.clone(),
                    })
                    .unwrap();
                h.worker.run_once();
                Some(h.issued("clear_queue"))
            }
            "discovery_correlation" => {
                h.backend
                    .query(Query::SessionCommands {
                        session: key.clone(),
                    })
                    .unwrap();
                h.worker.run_once();
                Some(h.issued("get_commands"))
            }
            "missing_id" => None,
            _ => Some("PRIVATE_UNOWNED".into()),
        };
        if cause == "runtime_crashed" {
            h.worker
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .unwrap()
                .set_runtime_state(crate::domain::RuntimeState::Crashed {
                    reason: "PRIVATE_CRASH".into(),
                });
        }
        let logs = tempdir().unwrap();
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
        logger
            .start_diagnostic(
                octarium_logging::DiagnosticOptions::new(&[
                    octarium_logging::DiagnosticScope::Wire,
                ])
                .unwrap()
                .with_level(octarium_logging::Level::Trace)
                .unwrap(),
            )
            .unwrap();
        h.worker
            .state
            .services
            .runtime
            .set_test_logger(logger.clone());
        let observation = octarium_agent_protocol::observation::ObservationProducer::default()
            .observe(octarium_agent_protocol::ObservationOrigin::Stdout);
        let context =
            serde_json::to_value(observation.context(&logger, &key.session.0, lease.generation))
                .unwrap();
        let response = crate::pi::protocol::RpcResponse {
            id: request,
            command: Some("PRIVATE_UNKNOWN_COMMAND".into()),
            success: true,
            data: Some(serde_json::json!({"PRIVATE_FRAME":"PRIVATE_PAYLOAD"})),
            error: None,
            raw: serde_json::json!({"PRIVATE_RAW":true}),
        };
        if cause == "runtime_crashed" {
            assert!(!h.worker.project_observed_session_response(
                &key.session,
                lease.generation,
                response.into(),
                Some(&observation)
            ));
        } else {
            h.trace.lock().unwrap().events.push(RuntimeEvent {
                observation,
                session_id: key.session.clone(),
                generation: lease.generation,
                kind: crate::pi::process::RuntimeEventKind::Record(
                    crate::pi::protocol::DecodedRecord::Response(response),
                ),
            });
            h.drain_runtime();
        }
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
        let mut records = Vec::new();
        for entry in fs::read_dir(directory).unwrap().flatten() {
            if entry.path().extension().is_some_and(|e| e == "jsonl") {
                let text = fs::read_to_string(entry.path()).unwrap();
                assert!(!text.contains("PRIVATE"));
                records.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
        let rejected: Vec<_> = records
            .iter()
            .filter(|r| {
                r["event"] == "runtime.event.observed"
                    && r["fields"]["stage"] == "response"
                    && r["fields"]["disposition"] == "rejected"
            })
            .collect();
        assert_eq!(rejected.len(), 1, "{cause}");
        assert_eq!(rejected[0]["context"], context);
        assert_eq!(rejected[0]["fields"]["reason"], cause);
        assert_eq!(rejected[0]["fields"]["command"], "unknown");
    }
}

#[test]
fn deferred_opening_invalidation_and_release_failure_keep_original_once_fields() {
    for branch in ["opening", "release"] {
        let mut h = harness();
        let key = h.session_key("PRIVATE_DEFERRED_OWNER");
        if branch == "opening" {
            h.saved_fixture(&key.session.0);
        } else {
            open_and_attach(&mut h, &key.session.0);
        }
        let logs = tempdir().unwrap();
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
        h.worker
            .state
            .services
            .runtime
            .set_test_logger(logger.clone());
        let request = if branch == "opening" {
            let request = h
                .backend
                .command(Command::OpenSession {
                    session: key.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
            std::thread::sleep(Duration::from_millis(12));
            h.worker.invalidate_workspace_opening(&h.workspace.clone());
            request
        } else {
            let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
            let request = h
                .backend
                .command(Command::ReleaseSession {
                    lease: lease.clone(),
                })
                .unwrap();
            h.worker.inner.run_once();
            assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .stop_outcomes
                .insert(
                    key.session.clone(),
                    RuntimeStopOutcome::TimedOut {
                        session_id: key.session.clone(),
                        generation: lease.generation,
                    },
                );
            std::thread::sleep(Duration::from_millis(12));
            h.drain_runtime();
            request
        };
        assert!(matches!(
            request.try_poll().unwrap(),
            RequestPoll::Ready(Err(_))
        ));
        for _ in 0..3 {
            h.worker.pump();
            let _ = request.try_poll().unwrap();
        }
        assert!(h.backend.inner.command_started.lock().unwrap().is_empty());
        assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
        let context = serde_json::to_value(crate::instrumentation::request_context(
            &logger,
            request.id(),
        ))
        .unwrap();
        let mut records = Vec::new();
        for entry in fs::read_dir(directory).unwrap().flatten() {
            if entry.path().extension().is_some_and(|e| e == "jsonl") {
                let text = fs::read_to_string(entry.path()).unwrap();
                assert!(!text.contains("PRIVATE"));
                records.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()),
                );
            }
        }
        let own: Vec<_> = records
            .iter()
            .filter(|r| r["context"]["request_ref"] == context["request_ref"])
            .collect();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0]["event"], "runtime.operation.failed");
        assert_eq!(
            own[0]["fields"]["phase"],
            if branch == "opening" {
                "execute"
            } else {
                "release"
            }
        );
        assert_eq!(
            own[0]["fields"]["operation"],
            if branch == "opening" {
                "open_session"
            } else {
                "release_session"
            }
        );
        assert_eq!(own[0]["fields"]["result"], "failed");
        assert_eq!(own[0]["fields"]["effect"], "uncertain");
        assert!(own[0]["fields"]["duration_ms"].as_u64().unwrap() >= 12);
    }
}

#[test]
fn actual_queue_nested_failure_is_not_confirmed_success() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "PRIVATE_QUEUE_ERROR");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let logs = tempdir().unwrap();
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
    h.worker
        .state
        .services
        .runtime
        .set_test_logger(logger.clone());
    let request = h
        .backend
        .command(Command::ClearQueue {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let receipt = h.issued("clear_queue");
    h.reply(&key, lease.generation, &receipt, false, None);
    assert!(
        matches!(request.try_poll().unwrap(),RequestPoll::Ready(Ok(CommandResult::QueueControlled(ref r)))if r.clear.is_err())
    );
    for _ in 0..3 {
        h.worker.pump();
    }
    assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
    let context = serde_json::to_value(crate::instrumentation::request_context(
        &logger,
        request.id(),
    ))
    .unwrap();
    let mut own = Vec::new();
    for entry in fs::read_dir(directory).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e == "jsonl") {
            let text = fs::read_to_string(entry.path()).unwrap();
            assert!(!text.contains("PRIVATE"));
            own.extend(
                text.lines()
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                    .filter(|r| r["context"]["request_ref"] == context["request_ref"]),
            );
        }
    }
    assert_eq!(own.len(), 1);
    assert_eq!(own[0]["event"], "runtime.operation.failed");
    assert_eq!(own[0]["fields"]["operation"], "clear_queue");
    assert_eq!(own[0]["fields"]["result"], "queue_controlled");
    assert_eq!(own[0]["fields"]["reason"], "rejected");
    assert_eq!(own[0]["fields"]["effect"], "uncertain");
}

/// One prompt-failure scenario. `None` means the bounded, non-blocking sink
/// dropped the record and reported it in health; the caller retries instead of
/// reading transport contention as a semantic failure.
fn prompt_failure_records(cancelled: bool) -> Option<Vec<serde_json::Value>> {
    let mut h = harness();
    let key = open_and_attach(&mut h, "PRIVATE_PROMPT_FAILURE");
    h.settle_attached_settings(&key);
    let logs = tempdir().unwrap();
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
    h.worker
        .state
        .services
        .runtime
        .set_test_logger(logger.clone());
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let request = h
        .backend
        .command(Command::Prompt {
            session: key.clone(),
            text: if cancelled {
                "PRIVATE_CANCELLED".into()
            } else {
                "".into()
            },
            mode: octarium_api::commands::PromptMode::Prompt,
        })
        .unwrap();
    h.worker.inner.run_once();
    if cancelled {
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
        h.worker
            .reject_prompt(&key.session, ErrorCode::Cancelled, "PRIVATE_CANCEL_DETAIL");
    }
    drop(held);
    assert!(matches!(
        request.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    let report = guard.shutdown(Duration::from_millis(500));
    let health = serde_json::to_value(report.health()).unwrap();
    let mut records = Vec::new();
    for entry in fs::read_dir(directory).unwrap().flatten() {
        if entry.path().extension().is_some_and(|e| e == "jsonl") {
            let text = fs::read_to_string(entry.path()).unwrap();
            assert!(!text.contains("PRIVATE"));
            records.extend(
                text.lines()
                    .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()),
            );
        }
    }
    let context = serde_json::to_value(crate::instrumentation::request_context(
        &logger,
        request.id(),
    ))
    .unwrap();
    let own: Vec<_> = records
        .into_iter()
        .filter(|r| r["context"]["request_ref"] == context["request_ref"])
        .collect();
    if !report.is_completed()
        || (own.is_empty() && crate::test_support::log_sink_dropped(&health) > 0)
    {
        return None;
    }
    if let Some(record) = own.first() {
        assert_eq!(record["context"], context);
    }
    Some(own)
}

#[test]
fn true_prompt_failed_and_cancelled_are_original_positive_records() {
    for cancelled in [false, true] {
        let own = (0..4)
            .find_map(|_| prompt_failure_records(cancelled))
            .unwrap_or_else(|| panic!("prompt failure record was dropped on every attempt"));
        assert_eq!(own.len(), 1);
        assert_eq!(
            own[0]["event"],
            if cancelled {
                "runtime.prompt.delivery_cancelled"
            } else {
                "runtime.prompt.delivery_failed"
            }
        );
        assert_eq!(
            own[0]["fields"]["effect"],
            if cancelled { "uncertain" } else { "none" }
        );
        assert_eq!(own[0]["fields"]["phase"], "transport_admission");
        assert_eq!(own[0]["fields"]["operation"], "prompt");
        assert_eq!(own[0]["fields"]["result"], "failed");
    }
}
