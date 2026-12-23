//! Typed observation inspection over the exact captured target.

use octarium_agent_protocol::AgentObservation;
use octarium_api::CommandResult;
use octarium_pi::{self as pi, process::RuntimeEventKind};

use super::*;

#[test]
fn typed_observation_inspection_dispatches_exact_opaque_target_through_existing_owner() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "typed-observation");
    seed(&mut h, &key);
    let target = seed_observation(&mut h, &key, "epoch-a");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let request =
        pi::protocol::subagents::observation::new_inspection_request(target, 100).unwrap();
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
    reply_observation_discovery(
        &mut h,
        &key,
        lease.generation,
        &receipt,
        "octarium-subagents-inspect",
    );
    let RequestPoll::Ready(Ok(CommandResult::ObservationInspectionDispatched {
        lease: actual,
        request: original,
    })) = handle.try_poll().unwrap()
    else {
        panic!("original inspection completion must settle");
    };
    assert_eq!(actual, lease);
    assert_eq!(original, request);
    assert_eq!(h.command_count("prompt"), before + 1);
    assert_eq!(
        h.trace.lock().unwrap().commands.last().unwrap().2,
        pi::protocol::subagents::observation::inspection_command(&request).unwrap()
    );
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), before + 1);
}

#[test]
fn typed_observation_inspection_rejects_foreign_epoch_node_and_generation_before_discovery() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "observation-admission");
    seed(&mut h, &key);
    let target = seed_observation(&mut h, &key, "epoch-a");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    for variant in 0..4 {
        let mut captured = lease.clone();
        let mut target = target.clone();
        match variant {
            0 => target.identity.owner_session_uuid = "foreign".into(),
            1 => target.epoch = "stale".into(),
            2 => target.identity.node_id = "missing".into(),
            _ => captured.generation += 1,
        }
        let request =
            pi::protocol::subagents::observation::new_inspection_request(target, 100).unwrap();
        let handle = h
            .backend
            .command(Command::InspectSubagentObservation {
                lease: captured,
                request,
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(
            handle.try_poll().unwrap(),
            RequestPoll::Ready(Err(_))
        ));
    }
    assert_eq!(h.command_count("get_commands"), 0);
}

#[test]
fn typed_observation_inspection_rechecks_epoch_capability_and_cancellation_on_original_completion()
{
    for variant in 0..3 {
        let mut h = harness();
        let key = open_and_attach(&mut h, "observation-discovery");
        seed(&mut h, &key);
        let target = seed_observation(&mut h, &key, "epoch-a");
        let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        let request =
            pi::protocol::subagents::observation::new_inspection_request(target, 100).unwrap();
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
        if variant == 0 {
            seed_observation(&mut h, &key, "epoch-b");
        }
        if variant == 2 {
            let cancel = h
                .backend
                .command(Command::CancelSubagentInspection {
                    lease: lease.clone(),
                    request_id: request.request_id.clone(),
                })
                .unwrap();
            h.worker.run_once();
            assert!(matches!(
                cancel.try_poll().unwrap(),
                RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
            ));
        }
        reply_observation_discovery(
            &mut h,
            &key,
            lease.generation,
            &receipt,
            if variant == 1 {
                "subagents-inspect-rpc"
            } else {
                "octarium-subagents-inspect"
            },
        );
        let RequestPoll::Ready(Err(error)) = handle.try_poll().unwrap() else {
            panic!("stale/foreign command discovery must not dispatch");
        };
        assert_eq!(
            error.code,
            match variant {
                0 => ErrorCode::InvalidInput,
                1 => ErrorCode::Unsupported,
                _ => ErrorCode::Cancelled,
            }
        );
        assert_eq!(h.command_count("prompt"), before);
        assert!(h.worker.state.interaction.inspections.is_empty());
    }
}

#[test]
fn observation_inspection_wrong_command_runtime_event_retains_terminal_policy() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "observation-runtime-correlation");
    seed(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let request = inspection_request(&mut h, &key);
    let handle = h
        .backend
        .command(Command::InspectSubagentObservation {
            lease: lease.clone(),
            request,
        })
        .unwrap();
    h.worker.run_once();
    let receipt = h.issued("get_commands");
    let before = h.command_count("prompt");
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
session_id: key.session.clone(),
        generation: lease.generation,
        kind: RuntimeEventKind::Record(pi::protocol::decode_record(
            serde_json::json!({"type":"response", "id":receipt, "command":"get_state", "success":true, "data":{"commands":[{"name":"subagents-inspect-rpc"}]}}),
        )),
    });
    h.drain_runtime();
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Unsupported)
    );
    assert!(
        h.worker
            .state
            .services
            .runtime
            .test_pending_command(&key.session, &receipt)
            .is_none()
    );
    assert_eq!(h.command_count("prompt"), before);
}
