//! Generation-bound composer command discovery.

use std::time::Instant;

use octarium_agent_protocol::{
    AgentEnvelope, AgentEvent, AgentObservation, AgentResponse, ResponsePayload,
    response::{AgentCommand, CommandInventory, SessionOperation},
};
use octarium_api::{BackendError, events::SubscriptionPoll};
use octarium_pi::{
    process::RuntimeEventKind,
    protocol::{DecodedRecord, decode_record},
};

use super::*;

#[test]
fn composer_command_discovery_is_a_real_generation_bound_read() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "composer-commands");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let before = h.command_count("prompt");
    let handle = h
        .backend
        .query(Query::SessionCommands {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    let receipt = h.issued("get_commands");
    let raw = serde_json::json!({"type":"response","id":receipt,"command":"get_commands","success":true,"data":{"commands":[{"name":"help","source":"prompt"},{"name":"agent","source":"extension"},{"name":"help","source":"prompt"}]}});
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: lease.generation,
        kind: RuntimeEventKind::Record(decode_record(raw)),
    });
    h.drain_runtime();
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::SessionCommands(names))) if names == vec!["agent", "help"])
    );
    assert_eq!(h.command_count("prompt"), before);
    let failure = h
        .backend
        .query(Query::SessionCommands {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    h.worker.expire_command_discoveries();
    h.worker.begin_retirement();
    assert!(matches!(
        failure.try_poll().unwrap(),
        RequestPoll::Ready(Err(BackendError {
            code: ErrorCode::Closed,
            ..
        }))
    ));
}

#[test]
fn composer_discovery_cannot_overwrite_live_replacements_and_identical_reads_coalesce() {
    fn inventory(revision: u64, names: &[&str]) -> CommandInventory {
        CommandInventory {
            revision: Some(revision),
            commands: names
                .iter()
                .map(|name| AgentCommand {
                    name: (*name).into(),
                    description: None,
                    input_hint: None,
                    source: "prompt".into(),
                })
                .collect(),
            ..Default::default()
        }
    }
    let mut h = harness();
    let key = open_and_attach(&mut h, "live-command-races");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let event = |kind| AgentEnvelope {
        session_id: key.session.clone(),
        generation: lease.generation,
        observation: AgentObservation::synthetic(),
        kind,
    };
    let response = |receipt, inventory| {
        AgentEvent::Response(Box::new(AgentResponse {
            id: Some(receipt),
            command: Some(SessionOperation::DiscoverCommands),
            success: true,
            error: None,
            payload: ResponsePayload::Commands(Ok(inventory)),
            selection_metadata: None,
            output: None,
        }))
    };
    let late = h
        .backend
        .query(Query::SessionCommands {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let old_receipt = h.issued("get_commands");
    h.trace
        .lock()
        .unwrap()
        .neutral_events
        .push(event(AgentEvent::CommandsChanged(inventory(
            2,
            &["current"],
        ))));
    h.drain_runtime();
    h.trace
        .lock()
        .unwrap()
        .neutral_events
        .push(event(response(old_receipt, inventory(1, &["obsolete"]))));
    h.drain_runtime();
    assert!(matches!(
        late.try_poll().unwrap(),
        RequestPoll::Ready(Err(BackendError {
            code: ErrorCode::StaleRevision,
            ..
        }))
    ));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .command_inventory()
            .unwrap()
            .commands[0]
            .name,
        "current"
    );
    let version = h.worker.state.sessions.sessions[&key.session].command_inventory_version();
    let observer = h.backend.snapshot_subscribe(vec![], None).unwrap();
    let mut readers = Vec::new();
    for _ in 0..2 {
        let handle = h
            .backend
            .query(Query::SessionCommands {
                session: key.clone(),
            })
            .unwrap();
        h.worker.run_once();
        readers.push((handle, h.issued("get_commands")));
    }
    for (handle, receipt) in readers {
        h.trace
            .lock()
            .unwrap()
            .neutral_events
            .push(event(response(receipt, inventory(2, &["current"]))));
        h.drain_runtime();
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::SessionCommands(names))) if names == ["current"])
        );
    }
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session].command_inventory_version(),
        version
    );
    while let SubscriptionPoll::Event(event) = observer.subscription.try_poll().unwrap() {
        assert!(
            !matches!(
                event.value,
                octarium_api::events::BackendEvent::SessionChanged(_)
            ),
            "identical catalog reads must not retransmit the session history"
        );
    }
    let expired = h
        .backend
        .query(Query::SessionCommands {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let receipt = h.issued("get_commands");
    h.worker
        .advance_command_discoveries(Instant::now() + Duration::from_secs(31));
    h.trace
        .lock()
        .unwrap()
        .neutral_events
        .push(event(response(receipt, inventory(3, &["expired"]))));
    h.drain_runtime();
    assert!(matches!(
        expired.try_poll().unwrap(),
        RequestPoll::Ready(Err(BackendError {
            code: ErrorCode::DeadlineExceeded,
            ..
        }))
    ));
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session].command_inventory_version(),
        version,
        "an expired read cannot change display or prompt-label authority"
    );
}

#[test]
fn composer_command_discovery_retries_runtime_contention_without_duplicate_dispatch() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "composer-contention");
    seed(&mut h, &key);
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let handle = h
        .backend
        .query(Query::SessionCommands {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("get_commands"), 0);
    drop(held);
    h.worker.expire_command_discoveries();
    assert_eq!(h.command_count("get_commands"), 1);
    h.worker.expire_command_discoveries();
    assert_eq!(h.command_count("get_commands"), 1);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let receipt = h.issued("get_commands");
    let response = decode_record(
        serde_json::json!({"type":"response", "id":receipt, "command":"get_commands", "success":true, "data":{"commands":[{"name":"skill:actual"}]}}),
    );
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: key.session.clone(),
        generation: lease.generation,
        kind: RuntimeEventKind::Record(response),
    });
    h.drain_runtime();
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::SessionCommands(names))) if names == vec!["skill:actual"])
    );
    assert_eq!(h.command_count("get_commands"), 1);
}

#[test]
fn composer_command_discovery_contention_deadline_and_retirement_never_send_late() {
    for retire in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "composer-expiry");
        seed(&mut h, &key);
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let handle = h
            .backend
            .query(Query::SessionCommands { session: key })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        if retire {
            h.worker.begin_retirement();
        } else {
            h.worker
                .advance_command_discoveries(Instant::now() + Duration::from_secs(11));
        }
        let expected = if retire {
            ErrorCode::Closed
        } else {
            ErrorCode::DeadlineExceeded
        };
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected)
        );
        drop(held);
        h.worker.expire_command_discoveries();
        assert_eq!(h.command_count("get_commands"), 0);
    }
}

#[test]
fn composer_command_discovery_rechecks_actual_generation_before_retry() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "composer-generation");
    seed(&mut h, &key);
    let runtime = h.worker.state.services.runtime.test_runtime();
    let mut held = runtime.lock().unwrap();
    let handle = h
        .backend
        .query(Query::SessionCommands {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    *held.running.get_mut(&key.session).unwrap() += 1;
    drop(held);
    h.worker.expire_command_discoveries();
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::StaleGeneration)
    );
    assert_eq!(h.command_count("get_commands"), 0);
}

#[test]
fn composer_command_discovery_ignores_foreign_generation_receipt_and_command() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "composer-correlation");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let handle = h
        .backend
        .query(Query::SessionCommands {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let receipt = h.issued("get_commands");
    let response = |command| {
        let DecodedRecord::Response(response) = decode_record(
            serde_json::json!({"type":"response", "id":receipt, "command":command, "success":true, "data":{"commands":[{"name":"actual"}]}}),
        ) else {
            panic!("response")
        };
        AgentResponse::from(response)
    };
    let actual = response("get_commands");
    h.worker
        .complete_command_discovery(&key.session, lease.generation + 1, &receipt, &actual);
    h.worker.complete_command_discovery(
        &SessionId("foreign".into()),
        lease.generation,
        &receipt,
        &actual,
    );
    h.worker
        .complete_command_discovery(&key.session, lease.generation, "foreign-receipt", &actual);
    h.worker.complete_command_discovery(
        &key.session,
        lease.generation,
        &receipt,
        &response("get_state"),
    );
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    h.worker
        .complete_command_discovery(&key.session, lease.generation, &receipt, &actual);
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::SessionCommands(names))) if names == vec!["actual"])
    );
    h.worker
        .complete_command_discovery(&key.session, lease.generation, &receipt, &actual);
    assert_eq!(h.command_count("get_commands"), 1);
}

#[test]
fn composer_command_discovery_mutation_busy_and_poison_are_terminal() {
    for poison in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "composer-terminal");
        if poison {
            seed(&mut h, &key);
            let runtime = h.worker.state.services.runtime.test_runtime();
            let _ = std::thread::spawn(move || {
                let _held = runtime.lock().unwrap();
                panic!("poison fixture");
            })
            .join();
        } // Without seed the initial prompt still owns the session.
        let handle = h
            .backend
            .query(Query::SessionCommands { session: key })
            .unwrap();
        h.worker.run_once();
        let expected = if poison {
            ErrorCode::WorkerFailed
        } else {
            ErrorCode::Busy
        };
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected)
        );
        h.worker.expire_command_discoveries();
        assert_eq!(h.command_count("get_commands"), 0);
    }
}

#[test]
fn composer_command_discovery_contention_has_bounded_capacity() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "composer-capacity");
    seed(&mut h, &key);
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let mut handles = Vec::new();
    for _ in 0..64 {
        let handle = h
            .backend
            .query(Query::SessionCommands {
                session: key.clone(),
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        handles.push(handle);
    }
    let overflow = h
        .backend
        .query(Query::SessionCommands { session: key })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(overflow.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Backpressure)
    );
    h.worker.begin_retirement();
    drop(held);
    h.worker.expire_command_discoveries();
    assert_eq!(h.command_count("get_commands"), 0);
}

#[test]
fn composer_command_discovery_retry_rechecks_lifecycle_and_transport_refusal() {
    for close in [false, true] {
        let mut h = harness();
        let key = open_and_attach(&mut h, "composer-retry-refusal");
        seed(&mut h, &key);
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let runtime = h.worker.state.services.runtime.test_runtime();
        let mut held = runtime.lock().unwrap();
        let handle = h
            .backend
            .query(Query::SessionCommands {
                session: key.clone(),
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        if close {
            h.worker
                .state
                .services
                .runtime
                .close_session(&key.session, Some(lease.generation));
        } else {
            held.send_error = Some(AgentCommandError::Backpressure {
                session_id: key.session.clone(),
                capacity: 1,
            });
        }
        drop(held);
        h.worker.expire_command_discoveries();
        let expected = if close {
            ErrorCode::Stopping
        } else {
            ErrorCode::Backpressure
        };
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected)
        );
        runtime.lock().unwrap().send_error = None;
        h.worker.expire_command_discoveries();
        assert_eq!(h.command_count("get_commands"), 0);
    }
}

#[test]
fn composer_command_discovery_preserves_host_receipt_for_wrong_command_runtime_event() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "composer-runtime-correlation");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let handle = h
        .backend
        .query(Query::SessionCommands {
            session: key.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let receipt = h.issued("get_commands");
    for command in [Some("get_state"), None] {
        h.trace.lock().unwrap().events.push(RuntimeEvent {
            observation: AgentObservation::synthetic(),
session_id: key.session.clone(),
            generation: lease.generation,
            kind: RuntimeEventKind::Record(decode_record(
                serde_json::json!({"type":"response", "id":receipt, "command":command, "success":true, "data":{"commands":[{"name":"wrong"}]}}),
            )),
        });
        h.drain_runtime();
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        assert!(
            h.worker
                .state
                .services
                .runtime
                .test_pending_command(&key.session, &receipt)
                .is_some(),
            "wrong command consumed discovery host receipt"
        );
        assert_eq!(h.command_count("get_commands"), 1);
    }
    let response = decode_record(
        serde_json::json!({"type":"response", "id":receipt, "command":"get_commands", "success":true, "data":{"commands":[{"name":"skill:actual"}]}}),
    );
    for _ in 0..2 {
        h.trace.lock().unwrap().events.push(RuntimeEvent {
            observation: AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: lease.generation,
            kind: RuntimeEventKind::Record(response.clone()),
        });
        h.drain_runtime();
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Ok(QueryResult::SessionCommands(names))) if names == vec!["skill:actual"])
        );
        assert!(
            h.worker
                .state
                .services
                .runtime
                .test_pending_command(&key.session, &receipt)
                .is_none()
        );
        assert_eq!(h.command_count("get_commands"), 1);
    }
}
