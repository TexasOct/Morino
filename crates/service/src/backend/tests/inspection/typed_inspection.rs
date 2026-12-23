//! Typed command inspection through the child-inspection owner.

use std::time::Instant;

use octarium_agent_protocol::{AgentObservation, SubagentCapabilities};
use octarium_api::{BackendError, CommandResult};
use octarium_logging::LoggingOptions;
use octarium_pi::{self as pi, process::RuntimeEventKind};
use serde_json::Value;

use super::*;

#[test]
fn typed_inspection_retains_discovery_and_dispatches_exact_request_once() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "typed-inspection");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let request = inspection_request(&mut h, &key);
    let before = h.command_count("prompt");
    let handle = h
        .backend
        .command(Command::InspectSubagentObservation {
            lease: lease.clone(),
            request: request.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("prompt"), before);
    let receipt = h.issued("get_commands");
    let duplicate = h
        .backend
        .command(Command::InspectSubagentObservation {
            lease: lease.clone(),
            request: request.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        duplicate.try_poll().unwrap(),
        RequestPoll::Ready(Err(BackendError {
            code: ErrorCode::Busy,
            ..
        }))
    ));
    let raw = serde_json::json!({"type":"response","id":receipt,"command":"get_commands","success":true,"data":{"commands":[{"name":"octarium-subagents-inspect","source":"extension"}]}});
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: lease.generation,
        kind: RuntimeEventKind::Record(pi::protocol::decode_record(raw)),
    });
    h.drain_runtime();
    match handle.try_poll().unwrap() {
        RequestPoll::Ready(Ok(CommandResult::ObservationInspectionDispatched {
            lease: actual,
            request: original,
        })) => {
            assert_eq!(actual, lease);
            assert_eq!(original, request);
        }
        other => panic!("unexpected inspection completion: {other:?}"),
    }
    assert_eq!(h.command_count("prompt"), before + 1);
    assert_eq!(
        h.trace.lock().unwrap().commands.last().unwrap().2,
        pi::protocol::subagents::observation::inspection_command(&request).unwrap()
    );
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), before + 1);
    assert!(
        h.backend.inner.command_started.lock().unwrap().is_empty(),
        "inspection terminal custody released"
    );
}

#[test]
fn typed_inspection_refuses_target_and_generation_and_expires_original_without_dispatch() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "typed-inspection-errors");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let request = inspection_request(&mut h, &key);
    for stale in [true, false] {
        let mut captured = lease.clone();
        let mut target = request.clone();
        if stale {
            captured.generation += 1;
        } else {
            target.target.identity.node_id = "missing".into();
        }
        let handle = h
            .backend
            .command(Command::InspectSubagentObservation {
                lease: captured,
                request: target,
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Err(_))
        ));
    }
    assert_eq!(h.command_count("get_commands"), 0);
    let handle = h
        .backend
        .command(Command::InspectSubagentObservation { lease, request })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    let receipt = h.issued("get_commands");
    let generation = h
        .worker
        .state
        .services
        .runtime
        .lease(&key.session)
        .unwrap()
        .generation;
    let before = h.command_count("prompt");
    h.worker
        .expire_inspections(Instant::now() + Duration::from_secs(11));
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Err(BackendError {
            code: ErrorCode::DeadlineExceeded,
            ..
        }))
    ));
    assert_eq!(h.command_count("prompt"), before);
    assert!(h.worker.state.interaction.inspections.is_empty());
    // Hold a real positive transport reply across the original deadline. It
    // cannot resurrect the original RequestId or manufacture a prompt.
    let raw = serde_json::json!({"type":"response","id":receipt,"command":"get_commands","success":true,"data":{"commands":[{"name":"octarium-subagents-inspect","source":"extension"}]}});
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation,
        kind: RuntimeEventKind::Record(pi::protocol::decode_record(raw)),
    });
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), before);
    assert!(h.worker.state.interaction.inspections.is_empty());
}

#[test]
fn typed_inspection_cancellation_and_stale_target_preserve_original_completion() {
    for cancel in [true, false] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "inspection-withdrawal");
        seed(&mut h, &key);
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let request = inspection_request(&mut h, &key);
        let handle = h
            .backend
            .command(Command::InspectSubagentObservation {
                lease: lease.clone(),
                request: request.clone(),
            })
            .unwrap();
        h.worker.run_once();
        let receipt = h.issued("get_commands");
        let before = h.command_count("prompt");
        if cancel {
            let wrong = h
                .backend
                .command(Command::CancelSubagentInspection {
                    lease: lease.clone(),
                    request_id: "another-request".into(),
                })
                .unwrap();
            h.worker.run_once();
            assert!(matches!(
                wrong.try_poll().unwrap(),
                RequestPoll::Ready(Err(BackendError {
                    code: ErrorCode::StaleRevision,
                    ..
                }))
            ));
            assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
            let withdrawal = h
                .backend
                .command(Command::CancelSubagentInspection {
                    lease: lease.clone(),
                    request_id: request.request_id,
                })
                .unwrap();
            h.worker.run_once();
            assert!(matches!(
                withdrawal.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
        } else {
            h.worker
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .unwrap()
                .conversation_mut()
                .subagent_observation
                .snapshot = None;
        }
        let raw = serde_json::json!({"type":"response","id":receipt,"command":"get_commands","success":true,"data":{"commands":[{"name":"octarium-subagents-inspect","source":"extension"}]}});
        h.trace.lock().unwrap().events.push(RuntimeEvent {
            observation: AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: lease.generation,
            kind: RuntimeEventKind::Record(pi::protocol::decode_record(raw)),
        });
        h.drain_runtime();
        let RequestPoll::Ready(Err(error)) = handle.try_poll().unwrap() else {
            panic!("original inspection must fail");
        };
        assert_eq!(
            error.code,
            if cancel {
                ErrorCode::Cancelled
            } else {
                ErrorCode::InvalidInput
            }
        );
        assert_eq!(h.command_count("prompt"), before);
        assert!(h.worker.state.interaction.inspections.is_empty());
    }
}

#[test]
fn logged_deferred_inspection_error_and_expiry_preserve_original_terminal_metadata() {
    for expire in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "PRIVATE_INSPECTION");
        seed(&mut h, &key);
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let inspection = inspection_request(&mut h, &key);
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
            .command(Command::InspectSubagentObservation {
                lease: lease.clone(),
                request: inspection,
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(request.try_poll().unwrap(), RequestPoll::Pending));
        std::thread::sleep(Duration::from_millis(12));
        if expire {
            h.worker
                .expire_inspections(Instant::now() + Duration::from_secs(11));
        } else {
            let receipt = h.issued("get_commands");
            h.reply(&key, lease.generation, &receipt, false, None);
        }
        assert!(matches!(
            request.try_poll().unwrap(),
            RequestPoll::Ready(Err(_))
        ));
        for _ in 0..3 {
            h.worker
                .expire_inspections(Instant::now() + Duration::from_secs(11));
            let _ = request.try_poll().unwrap();
        }
        assert!(h.backend.inner.command_started.lock().unwrap().is_empty());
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
        assert_eq!(own[0]["fields"]["operation"], "inspect");
        assert_eq!(own[0]["fields"]["result"], "failed");
        assert_eq!(own[0]["fields"]["effect"], "uncertain");
        assert!(own[0]["fields"]["duration_ms"].as_u64().unwrap() >= 12);
    }
}

#[test]
fn missing_active_port_refuses_without_discovery_and_keeps_passive_facts() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "passive-only");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .subagents_unavailable = true;
    let before = h.trace.lock().unwrap().commands.len();
    let mut request = inspection_request(&mut h, &key);
    request.request_id = "exact-request".into();
    let handle = h
        .backend
        .command(Command::InspectSubagentObservation { lease, request })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Err(BackendError {
            code: ErrorCode::Unsupported,
            ..
        }))
    ));
    assert_eq!(h.trace.lock().unwrap().commands.len(), before);
    assert!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .subagents
            .is_some()
    );
}

#[test]
fn inspection_discovery_uses_typed_capability_and_ignores_opaque_inventory() {
    use octarium_agent_protocol::{
        AgentEnvelope, AgentEvent, AgentResponse, ResponsePayload,
        response::{CommandInventory, SessionOperation},
    };
    for supported in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "typed-capability");
        seed(&mut h, &key);
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let mut request = inspection_request(&mut h, &key);
        request.request_id = "preserved-request".into();
        let handle = h
            .backend
            .command(Command::InspectSubagentObservation {
                lease: lease.clone(),
                request: request.clone(),
            })
            .unwrap();
        h.worker.run_once();
        let receipt = h.issued("get_commands");
        let before = h.command_count("prompt");
        h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
            session_id: key.session.clone(), generation: lease.generation, observation: AgentObservation::synthetic(),
            kind: AgentEvent::Response(Box::new(AgentResponse {
                id: Some(receipt), command: Some(SessionOperation::DiscoverCommands), success: true, error: None, selection_metadata: None,
                payload: ResponsePayload::Commands(Ok(CommandInventory { subagents: SubagentCapabilities { inspect: supported, ..Default::default() }, ..Default::default() })),
                output: Some(serde_json::json!({"commands":[{"name": if supported { "foreign" } else { "subagents-inspect-rpc" }, "source":"extension"}]})),
            })),
        });
        h.drain_runtime();
        if supported {
            assert!(
                matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::ObservationInspectionDispatched { request: returned, .. })) if returned == request)
            );
            assert_eq!(h.command_count("prompt"), before + 1);
        } else {
            assert!(matches!(
                handle.try_poll().unwrap(),
                RequestPoll::Ready(Err(BackendError {
                    code: ErrorCode::Unsupported,
                    ..
                }))
            ));
            assert_eq!(h.command_count("prompt"), before);
        }
    }
}
