use octarium_agent_protocol::AgentObservation;
use octarium_api::{CommandResult, RequestHandle, SessionKey, identity::RuntimeLease};
use octarium_domain::{ActivityState, RuntimeState, TimelineItem};
use octarium_logging::LoggingOptions;
use octarium_pi::{process::RuntimeEventKind, protocol::decode_record};
use serde_json::Value;

use super::*;

fn idle(h: &mut Harness, name: &str) -> (SessionKey, RuntimeLease) {
    let key = open_and_attach(h, name);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let receipt = h.issued("prompt");
    h.reply(
        &key,
        lease.generation,
        &receipt,
        true,
        Some(serde_json::json!({"disposition":"started"})),
    );
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .set_runtime_state(RuntimeState::Idle);
    (key, lease)
}
fn compact_reply(
    h: &mut Harness,
    key: &SessionKey,
    generation: u64,
    receipt: &str,
    command: &str,
    success: bool,
) {
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
session_id: key.session.clone(), generation,
        kind: RuntimeEventKind::Record(decode_record(serde_json::json!({"type":"response","id":receipt,"command":command,"success":success,"error":"fixture rejection"}))),
    });
    h.drain_runtime();
}
#[test]
fn native_compact_routes_exact_rpc_and_correlates_without_prompt() {
    let mut h = harness();
    let (key, lease) = idle(&mut h, "native-compact");
    let before = h.command_count("prompt");
    let handle = h
        .backend
        .command(Command::CompactSession {
            lease: lease.clone(),
            custom_instructions: Some("Keep API 🦀".into()),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("compact"), 1);
    assert_eq!(h.command_count("prompt"), before);
    assert!(
        h.trace
            .lock()
            .unwrap()
            .commands
            .iter()
            .any(|(_, _, c)| c["type"] == "compact" && c["customInstructions"] == "Keep API 🦀")
    );
    let receipt = h.issued("compact");
    compact_reply(&mut h, &key, lease.generation, &receipt, "prompt", true);
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    compact_reply(&mut h, &key, lease.generation, &receipt, "compact", true);
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
}
#[test]
fn native_compact_busy_failure_stale_and_deadline_are_terminal() {
    for case in ["busy", "queued", "failure", "stale", "deadline"] {
        let mut h = harness();
        let (key, lease) = idle(&mut h, case);
        if case == "busy" {
            h.worker
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .unwrap()
                .set_runtime_state(RuntimeState::Running);
        }
        if case == "queued" {
            h.worker
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .unwrap()
                .conversation_mut()
                .steering_queue
                .push("retained original".into());
        }
        let handle = h
            .backend
            .command(Command::CompactSession {
                lease: lease.clone(),
                custom_instructions: None,
            })
            .unwrap();
        h.worker.run_once();
        match case {
            "busy" | "queued" => assert_eq!(h.command_count("compact"), 0),
            "failure" => {
                let receipt = h.issued("compact");
                compact_reply(&mut h, &key, lease.generation, &receipt, "compact", false);
            }
            "stale" => {
                h.worker
                    .state
                    .services
                    .runtime
                    .stop_generation(key.session.clone(), lease.generation);
                h.drain_runtime();
            }
            "deadline" => {
                h.worker
                    .state
                    .interaction
                    .native_commands
                    .get_mut(&key.session)
                    .unwrap()
                    .observer
                    .as_mut()
                    .unwrap()
                    .deadline = std::time::Instant::now();
                h.worker.expire_native_commands();
            }
            _ => unreachable!(),
        }
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(_))),
            "{case}"
        );
    }
}

#[test]
fn native_compact_allows_stop_work_clear_before_abort_and_rejects_queue_owner() {
    let mut h = harness();
    let (key, lease) = idle(&mut h, "native-stop");
    let compact = h
        .backend
        .command(Command::CompactSession {
            lease: lease.clone(),
            custom_instructions: None,
        })
        .unwrap();
    h.worker.run_once();
    let stop = h
        .backend
        .command(Command::StopWork {
            lease: lease.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert_eq!(h.command_count("clear_queue"), 1);
    assert_eq!(h.command_count("abort"), 0);
    let clear = h.issued("clear_queue");
    h.reply(
        &key,
        lease.generation,
        &clear,
        true,
        Some(serde_json::json!({"steering":["original queued"],"followUp":[]})),
    );
    assert_eq!(h.command_count("abort"), 1);
    let abort = h.issued("abort");
    h.reply(&key, lease.generation, &abort, true, None);
    assert!(
        matches!(stop.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::QueueControlled(receipt))) if receipt.clear.as_ref().unwrap().steering == ["original queued"])
    );
    let receipt = h.issued("compact");
    compact_reply(&mut h, &key, lease.generation, &receipt, "compact", false);
    assert!(matches!(
        compact.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
}

#[test]
fn native_command_catalog_retains_real_resource_metadata() {
    let mut h = harness();
    let (key, lease) = idle(&mut h, "native-catalog");
    let query = h
        .backend
        .query(Query::SessionCommandCatalog {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let receipt = h.issued("get_commands");
    h.trace.lock().unwrap().events.push(RuntimeEvent { observation: AgentObservation::synthetic(),
session_id: key.session.clone(), generation: lease.generation, kind: RuntimeEventKind::Record(decode_record(serde_json::json!({"type":"response","id":receipt,"command":"get_commands","success":true,"data":{"commands":[{"name":"skill:design","source":"skill","description":"Design API"},{"name":"compact","source":"prompt","description":"Shadow"}]}}))) });
    h.drain_runtime();
    assert!(
        matches!(query.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::SessionCommandCatalog(commands))) if commands.len() == 2 && commands[1].description.as_deref() == Some("Design API") && commands[1].source == "skill")
    );
}

#[test]
fn native_manual_compaction_events_settle_without_agent_settled() {
    for outcome in ["success", "failure", "abort"] {
        let success = outcome == "success";
        let mut h = harness();
        let (key, lease) = idle(&mut h, "manual-events");
        let handle = h
            .backend
            .command(Command::CompactSession {
                lease: lease.clone(),
                custom_instructions: None,
            })
            .unwrap();
        h.worker.run_once();
        for raw in [
            serde_json::json!({"type":"compaction_start","reason":"manual"}),
            serde_json::json!({"type":"compaction_end","result":{"summary":"done"},"aborted":outcome=="abort","errorMessage":if outcome=="failure" {Some("provider failed")} else {None},"willRetry":false}),
        ] {
            h.trace.lock().unwrap().events.push(RuntimeEvent {
                observation: AgentObservation::synthetic(),
                session_id: key.session.clone(),
                generation: lease.generation,
                kind: RuntimeEventKind::Record(decode_record(raw)),
            });
            h.drain_runtime();
        }
        let receipt = h.issued("compact");
        compact_reply(&mut h, &key, lease.generation, &receipt, "compact", success);
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Ready(_)));
        let resource = &h.worker.state.sessions.sessions[&key.session];
        assert_eq!(resource.runtime_state(), &RuntimeState::Idle);
        assert!(resource.conversation().is_idle());
        assert!(!resource.uses_queue_drafts());
        let rows = resource
            .conversation()
            .timeline
            .iter()
            .filter_map(|item| match item {
                TimelineItem::Compaction(item) => Some(item),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].state,
            if success {
                ActivityState::Succeeded
            } else if outcome == "abort" {
                ActivityState::Cancelled
            } else {
                ActivityState::Failed
            }
        );
        if success {
            h.settle_attached_settings(&key);
        }
        h.worker.expire_native_commands();
        assert!(h.worker.state.services.runtime.settled_idle_candidate(
            &key.session,
            std::time::Instant::now() + std::time::Duration::from_secs(600),
            std::time::Duration::ZERO
        ));
        let next = h
            .backend
            .command(Command::CompactSession {
                lease: lease.clone(),
                custom_instructions: None,
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(next.try_poll().unwrap(), RequestPoll::Pending));
    }
}

fn manual_event(h: &mut Harness, key: &SessionKey, generation: u64, raw: Value) {
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(decode_record(raw)),
    });
    h.drain_runtime();
}
#[test]
fn native_manual_settlement_fences_automatic_stale_new_work_and_timeout() {
    for case in ["automatic", "stale", "new-work", "timeout"] {
        let mut h = harness();
        let (key, lease) = idle(&mut h, case);
        let handle = if case != "automatic" {
            let r = h
                .backend
                .command(Command::CompactSession {
                    lease: lease.clone(),
                    custom_instructions: None,
                })
                .unwrap();
            h.worker.run_once();
            Some(r)
        } else {
            None
        };
        manual_event(
            &mut h,
            &key,
            lease.generation,
            serde_json::json!({"type":"compaction_start","reason":if case=="automatic" {"threshold"} else {"manual"}}),
        );
        if case == "new-work" {
            manual_event(
                &mut h,
                &key,
                lease.generation,
                serde_json::json!({"type":"agent_start"}),
            );
        }
        if case == "timeout" {
            h.worker
                .state
                .interaction
                .native_commands
                .get_mut(&key.session)
                .unwrap()
                .observer
                .as_mut()
                .unwrap()
                .deadline = std::time::Instant::now();
            h.worker.expire_native_commands();
            assert!(matches!(
                handle.as_ref().unwrap().try_poll().unwrap(),
                RequestPoll::Ready(Err(_))
            ));
            assert_eq!(
                h.worker.state.sessions.sessions[&key.session].runtime_state(),
                &RuntimeState::Compacting
            );
        }
        manual_event(
            &mut h,
            &key,
            if case == "stale" {
                lease.generation + 1
            } else {
                lease.generation
            },
            serde_json::json!({"type":"compaction_end","result":{"summary":"done"},"willRetry":false}),
        );
        if case == "stale" {
            assert_eq!(
                h.worker.state.sessions.sessions[&key.session].runtime_state(),
                &RuntimeState::Compacting
            );
            continue;
        }
        if case == "timeout" {
            assert_eq!(
                h.worker.state.sessions.sessions[&key.session].runtime_state(),
                &RuntimeState::Idle
            );
            assert!(
                !h.worker
                    .state
                    .interaction
                    .native_commands
                    .contains_key(&key.session)
            );
            continue;
        }
        if case == "new-work" {
            let receipt = h.issued("compact");
            compact_reply(&mut h, &key, lease.generation, &receipt, "compact", false);
        }
        assert_eq!(
            h.worker.state.sessions.sessions[&key.session].runtime_state(),
            &RuntimeState::Running
        );
    }
}

fn assert_compact_applied(h: &mut Harness, handle: &RequestHandle<CommandResult>) {
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    let query = h
        .backend
        .query(Query::RequestOutcome {
            request: handle.id().clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(query.try_poll().unwrap(),RequestPoll::Ready(Ok(QueryResult::RequestOutcome(octarium_api::requests::RetainedOutcome::Command(Ok(result))))) if matches!(*result,CommandResult::Applied{..}))
    );
}
#[test]
fn native_compact_refresh_cannot_rewrite_success_after_original_deadline() {
    let mut h = harness();
    let (key, lease) = idle(&mut h, "refresh-deadline");
    let handle = h
        .backend
        .command(Command::CompactSession {
            lease: lease.clone(),
            custom_instructions: None,
        })
        .unwrap();
    h.worker.run_once();
    let original_deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
    h.worker
        .state
        .interaction
        .native_commands
        .get_mut(&key.session)
        .unwrap()
        .observer
        .as_mut()
        .unwrap()
        .deadline = original_deadline;
    manual_event(
        &mut h,
        &key,
        lease.generation,
        serde_json::json!({"type":"compaction_start","reason":"manual"}),
    );
    manual_event(
        &mut h,
        &key,
        lease.generation,
        serde_json::json!({"type":"compaction_end","result":{"summary":"done"},"willRetry":false}),
    );
    let receipt = h.issued("compact");
    compact_reply(&mut h, &key, lease.generation, &receipt, "compact", true);
    assert_compact_applied(&mut h, &handle);
    let state = h.issued("get_state");
    h.reply(
        &key,
        lease.generation,
        &state,
        true,
        Some(effective_state(&key, "high")),
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .history_pending(&key.session)
    );
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .settings
            .operation
            .is_some()
    );
    h.worker
        .advance_native_commands(original_deadline + std::time::Duration::from_secs(1));
    assert_compact_applied(&mut h, &handle);
    assert!(
        h.worker
            .state
            .interaction
            .native_commands
            .contains_key(&key.session),
        "refresh still owns fence"
    );
    h.settle_attached_settings(&key);
    h.worker.expire_native_commands();
    assert!(
        !h.worker
            .state
            .interaction
            .native_commands
            .contains_key(&key.session)
    );
    assert!(h.worker.state.services.runtime.settled_idle_candidate(
        &key.session,
        std::time::Instant::now() + std::time::Duration::from_secs(600),
        std::time::Duration::ZERO
    ));
    assert_compact_applied(&mut h, &handle);
}

#[test]
fn native_compact_refresh_lifecycle_failure_and_new_work_preserve_success() {
    for case in [
        "close",
        "stale",
        "new-work",
        "read-failure",
        "read-timeout",
        "send-failure",
    ] {
        let mut h = harness();
        let (key, lease) = idle(&mut h, case);
        let handle = h
            .backend
            .command(Command::CompactSession {
                lease: lease.clone(),
                custom_instructions: None,
            })
            .unwrap();
        h.worker.run_once();
        manual_event(
            &mut h,
            &key,
            lease.generation,
            serde_json::json!({"type":"compaction_start","reason":"manual"}),
        );
        manual_event(
            &mut h,
            &key,
            lease.generation,
            serde_json::json!({"type":"compaction_end","result":{"summary":"done"},"willRetry":false}),
        );
        if case == "send-failure" {
            h.worker
                .state
                .services
                .runtime
                .test_runtime()
                .lock()
                .unwrap()
                .send_error = Some(AgentCommandError::Backpressure {
                session_id: key.session.clone(),
                capacity: 1,
            });
        }
        let receipt = h.issued("compact");
        compact_reply(&mut h, &key, lease.generation, &receipt, "compact", true);
        assert_compact_applied(&mut h, &handle);
        match case {
            "close" => {
                let prepare = h
                    .backend
                    .command(Command::PrepareSessionClose {
                        session: key.clone(),
                    })
                    .unwrap();
                h.worker.run_once();
                assert!(matches!(
                    prepare.try_poll().unwrap(),
                    RequestPoll::Ready(Ok(CommandResult::SessionClosePrepared { .. }))
                ));
            }
            "stale" => {
                h.worker
                    .state
                    .services
                    .runtime
                    .stop_generation(key.session.clone(), lease.generation);
                h.drain_runtime();
            }
            "new-work" => {
                manual_event(
                    &mut h,
                    &key,
                    lease.generation,
                    serde_json::json!({"type":"agent_start"}),
                );
                h.settle_attached_settings(&key);
            }
            "read-failure" => {
                let state = h.issued("get_state");
                h.reply(&key, lease.generation, &state, false, None);
                // Compact explicitly owns a separate history read too.
                let history = h.issued("get_entries");
                h.reply(&key, lease.generation, &history, false, None);
            }
            "read-timeout" => {
                // Settings owns its own timeout after the command is terminal.
                let mut changed = Vec::new();
                h.worker.tick_settings(
                    std::time::Instant::now() + std::time::Duration::from_secs(600),
                    &mut changed,
                );
                h.worker.expire_native_commands();
                assert!(
                    h.worker
                        .state
                        .interaction
                        .native_commands
                        .contains_key(&key.session),
                    "refresh must retain custody until the accepted read terminates"
                );
                let state = h.issued("get_state");
                h.reply(&key, lease.generation, &state, false, None);
                let history = h.issued("get_entries");
                h.reply(&key, lease.generation, &history, false, None);
            }
            "send-failure" => {}
            _ => unreachable!(),
        }
        h.worker.expire_native_commands();
        assert_compact_applied(&mut h, &handle);
        assert!(
            !h.worker
                .state
                .interaction
                .native_commands
                .contains_key(&key.session),
            "{case}: leaked refresh"
        );
        if case == "new-work" {
            assert_eq!(
                h.worker.state.sessions.sessions[&key.session].runtime_state(),
                &RuntimeState::Running
            );
            assert!(!h.worker.state.services.runtime.settled_idle_candidate(
                &key.session,
                std::time::Instant::now() + std::time::Duration::from_secs(600),
                std::time::Duration::ZERO
            ));
        }
        if matches!(case, "read-failure" | "read-timeout" | "send-failure") {
            assert!(
                h.worker.state.services.runtime.settled_idle_candidate(
                    &key.session,
                    std::time::Instant::now() + std::time::Duration::from_secs(600),
                    std::time::Duration::ZERO
                ),
                "{case}: idle rearm"
            );
        }
    }
}

#[test]
fn native_compact_timeout_stays_terminal_after_late_success() {
    let mut h = harness();
    let (key, lease) = idle(&mut h, "late-success");
    let handle = h
        .backend
        .command(Command::CompactSession {
            lease: lease.clone(),
            custom_instructions: None,
        })
        .unwrap();
    h.worker.run_once();
    manual_event(
        &mut h,
        &key,
        lease.generation,
        serde_json::json!({"type":"compaction_start","reason":"manual"}),
    );
    h.worker
        .state
        .interaction
        .native_commands
        .get_mut(&key.session)
        .unwrap()
        .observer
        .as_mut()
        .unwrap()
        .deadline = std::time::Instant::now();
    h.worker.expire_native_commands();
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::DeadlineExceeded)
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session].runtime_state(),
        &RuntimeState::Compacting
    );
    let receipt = h.issued("compact");
    compact_reply(&mut h, &key, lease.generation, &receipt, "compact", true);
    let query = h
        .backend
        .query(Query::RequestOutcome {
            request: handle.id().clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(query.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::RequestOutcome(octarium_api::requests::RetainedOutcome::Command(Err(error))))) if error.code == ErrorCode::DeadlineExceeded)
    );
    manual_event(
        &mut h,
        &key,
        lease.generation,
        serde_json::json!({"type":"compaction_end","result":{"summary":"done"},"willRetry":false}),
    );
    h.settle_attached_settings(&key);
    h.worker.expire_native_commands();
    assert!(
        !h.worker
            .state
            .interaction
            .native_commands
            .contains_key(&key.session)
    );
}

#[test]
fn logged_original_compaction_error_timeout_and_retirement_are_once_not_prompt_or_query() {
    for mode in ["response", "timeout", "retirement"] {
        let mut h = harness();
        let (key, lease) = idle(&mut h, "PRIVATE_COMPACTION");
        h.settle_attached_settings(&key);
        let logs = tempdir().unwrap();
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
        h.worker
            .state
            .services
            .runtime
            .set_test_logger(logger.clone());
        let request = h
            .backend
            .command(Command::CompactSession {
                lease: lease.clone(),
                custom_instructions: Some("PRIVATE_INSTRUCTION".into()),
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
        let receipt = h.issued("compact");
        std::thread::sleep(Duration::from_millis(12));
        match mode {
            "response" => compact_reply(&mut h, &key, lease.generation, &receipt, "compact", false),
            "timeout" => {
                h.worker
                    .state
                    .interaction
                    .native_commands
                    .get_mut(&key.session)
                    .unwrap()
                    .observer
                    .as_mut()
                    .unwrap()
                    .deadline = std::time::Instant::now();
                h.worker.expire_native_commands();
            }
            _ => h.worker.retire_native_commands(),
        };
        assert!(matches!(
            request.try_poll().unwrap(),
            RequestPoll::Ready(Err(_))
        ));
        h.worker.retire_native_commands();
        for _ in 0..3 {
            let _ = request.try_poll().unwrap();
            h.worker.pump();
        }
        assert!(h.backend.inner.command_started.lock().unwrap().is_empty());
        assert_eq!(logger.health().invalid_fields(), 0);
        assert!(guard.shutdown(Duration::from_millis(500)).is_completed());
        let context =
            serde_json::to_value(octarium_telemetry::request_context(&logger, request.id()))
                .unwrap();
        let mut records = Vec::new();
        for entry in fs::read_dir(directory).unwrap().flatten() {
            if entry.path().extension().is_some_and(|e| e == "jsonl") {
                let text = fs::read_to_string(entry.path()).unwrap();
                assert!(!text.contains("PRIVATE"));
                records.extend(
                    text.lines()
                        .map(|line| serde_json::from_str::<Value>(line).unwrap()),
                );
            }
        }
        let own: Vec<_> = records
            .iter()
            .filter(|r| r["context"]["request_ref"] == context["request_ref"])
            .collect();
        assert_eq!(own.len(), 1);
        assert_eq!(own[0]["event"], "runtime.operation.failed");
        assert_eq!(own[0]["fields"]["operation"], "compact");
        assert_eq!(own[0]["fields"]["result"], "failed");
        assert_eq!(own[0]["fields"]["phase"], "compaction");
        assert_eq!(own[0]["fields"]["effect"], "uncertain");
        assert!(own[0]["fields"]["duration_ms"].as_u64().unwrap() >= 12);
        assert_eq!(
            own[0]["fields"]["reason"],
            match mode {
                "response" => "rejected",
                "timeout" => "deadline_exceeded",
                _ => "closed",
            }
        );
    }
}
