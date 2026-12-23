//! Child steering and shared inspection/control ownership.

use std::time::{Duration, Instant};

use octarium_agent_protocol::{AgentEvent, AgentObservation};
use octarium_api::{BackendError, CommandResult};
use octarium_domain::session::subagents::SubagentState;
use octarium_pi::{self as pi, process::RuntimeEventKind};

use super::*;

#[test]
fn child_steering_dispatches_exact_target_without_parent_draft_or_conversation_changes() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "steering-owner");
    seed(&mut h, &key);
    let target = seed_control(&mut h, &key);
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .drafts_mut()
        .prompt = "parent draft".into();
    let before_drafts = h.worker.state.sessions.sessions[&key.session]
        .drafts()
        .clone();
    let before_phase = h.worker.state.sessions.sessions[&key.session]
        .conversation()
        .phase
        .clone();
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let request =
        pi::protocol::subagents::observation::new_steer_request(target, " exact child 😀\n".into())
            .unwrap();
    let handle = h
        .backend
        .command(Command::SteerSubagentObservation {
            lease: lease.clone(),
            request: request.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let discovery = h.issued("get_commands");
    reply_observation_discovery(
        &mut h,
        &key,
        lease.generation,
        &discovery,
        "octarium-subagents-steer",
    );
    let RequestPoll::Ready(Ok(CommandResult::ChildSteeringDispatched {
        lease: returned,
        request: original,
    })) = handle.try_poll().unwrap()
    else {
        panic!("exact dispatch completion");
    };
    assert_eq!(returned, lease);
    assert_eq!(original, request);
    assert_eq!(
        h.trace.lock().unwrap().commands.last().unwrap().2,
        pi::protocol::subagents::observation::steer_command(&request).unwrap()
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session].drafts(),
        &before_drafts
    );
    assert_eq!(
        h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .phase,
        before_phase
    );
}

#[test]
fn child_steering_retains_original_completion_across_both_unsent_lock_phases() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "steering-contention");
    seed(&mut h, &key);
    let target = seed_control(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let request = pi::protocol::subagents::observation::new_steer_request(
        target,
        "deliver exactly once".into(),
    )
    .unwrap();
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let handle = h
        .backend
        .command(Command::SteerSubagentObservation {
            lease: lease.clone(),
            request: request.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("get_commands"), 0);
    drop(held);
    h.worker.expire_inspections(Instant::now());
    let receipt = h.issued("get_commands");
    assert_eq!(h.command_count("get_commands"), 1);
    let event = pi::agent::runtime::normalize_event(
        RuntimeEvent {
            observation: AgentObservation::synthetic(),
            session_id: key.session.clone(),
            generation: lease.generation,
            kind: RuntimeEventKind::Record(pi::protocol::decode_record(serde_json::json!({
                "type":"response", "id":receipt, "command":"get_commands", "success":true,
                "data":{"commands":[{"name":"octarium-subagents-steer","source":"extension"}]}
            }))),
        },
        Some("get_commands"),
    );
    let AgentEvent::Response(response) = event.kind else {
        panic!("a discovery response");
    };
    let before = h.trace.lock().unwrap().commands.len();
    let held = runtime.lock().unwrap();
    h.worker
        .complete_inspection_discovery(&key.session, lease.generation, &receipt, &response);
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.trace.lock().unwrap().commands.len(), before);
    drop(held);
    h.worker.expire_inspections(Instant::now());
    assert!(matches!(handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::ChildSteeringDispatched { request: returned, .. }))
        if returned == request));
    assert_eq!(h.trace.lock().unwrap().commands.len(), before + 1);
    h.worker.expire_inspections(Instant::now());
    assert_eq!(h.trace.lock().unwrap().commands.len(), before + 1);
    assert_eq!(h.command_count("get_commands"), 1);
}

#[test]
fn child_steering_unsent_deadline_never_dispatches_late() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "steering-unsent-expired");
    seed(&mut h, &key);
    let target = seed_control(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let request =
        pi::protocol::subagents::observation::new_steer_request(target, "must not send".into())
            .unwrap();
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let handle = h
        .backend
        .command(Command::SteerSubagentObservation { lease, request })
        .unwrap();
    h.worker.run_once();
    h.worker
        .expire_inspections(Instant::now() + Duration::from_secs(11));
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Err(BackendError {
            code: ErrorCode::DeadlineExceeded,
            ..
        }))
    ));
    drop(held);
    h.worker.expire_inspections(Instant::now());
    assert_eq!(h.command_count("get_commands"), 0);
}

#[test]
fn child_steering_rejects_foreign_terminal_unsupported_and_stale_targets_before_any_discovery() {
    for variant in 0..7 {
        let mut h = harness();
        let key = open_and_attach(&mut h, "steering-refusal");
        seed(&mut h, &key);
        let mut target = seed_control(&mut h, &key);
        let mut lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
        match variant {
            0 => target.identity.owner_session_uuid = "foreign".into(),
            1 => target.identity.node_id = "missing".into(),
            2 => target.epoch = "old".into(),
            3 => lease.generation += 1,
            4 => {
                h.worker
                    .state
                    .sessions
                    .sessions
                    .get_mut(&key.session)
                    .unwrap()
                    .conversation_mut()
                    .subagent_observation
                    .snapshot
                    .as_mut()
                    .unwrap()
                    .roots[0]
                    .controls = None
            }
            5 => {
                h.worker
                    .state
                    .sessions
                    .sessions
                    .get_mut(&key.session)
                    .unwrap()
                    .conversation_mut()
                    .subagent_observation
                    .snapshot
                    .as_mut()
                    .unwrap()
                    .roots[0]
                    .state = SubagentState::Complete
            }
            _ => h
                .worker
                .state
                .sessions
                .sessions
                .get_mut(&key.session)
                .unwrap()
                .conversation_mut()
                .subagent_observation
                .disconnect(),
        }
        let request =
            pi::protocol::subagents::observation::new_steer_request(target, "text".into()).unwrap();
        let before = h.command_count("prompt");
        let handle = h
            .backend
            .command(Command::SteerSubagentObservation { lease, request })
            .unwrap();
        h.worker.run_once();
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(_))),
            "variant {variant}"
        );
        assert_eq!(h.command_count("get_commands"), 0);
        assert_eq!(h.command_count("prompt"), before);
    }
}

#[test]
fn independent_inspections_and_steering_share_owner_without_cross_cancellation_or_starvation() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "multiple-agent-views");
    seed(&mut h, &key);
    let target = seed_control(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let inspection =
        pi::protocol::subagents::observation::new_inspection_request(target.clone(), 100).unwrap();
    let read = h
        .backend
        .command(Command::InspectSubagentObservation {
            lease: lease.clone(),
            request: inspection.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let read_discovery = h.issued("get_commands");
    let request =
        pi::protocol::subagents::observation::new_steer_request(target, "one child".into())
            .unwrap();
    let control = h
        .backend
        .command(Command::SteerSubagentObservation {
            lease: lease.clone(),
            request: request.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let control_discovery = h.issued("get_commands");
    assert_ne!(read_discovery, control_discovery);
    let withdraw = h
        .backend
        .command(Command::CancelSubagentInspection {
            lease: lease.clone(),
            request_id: request.request_id.clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        withdraw.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    reply_observation_discovery(
        &mut h,
        &key,
        lease.generation,
        &read_discovery,
        "octarium-subagents-inspect",
    );
    reply_observation_discovery(
        &mut h,
        &key,
        lease.generation,
        &control_discovery,
        "octarium-subagents-steer",
    );
    assert!(matches!(
        read.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::ObservationInspectionDispatched { .. }))
    ));
    assert!(
        matches!(control.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::ChildSteeringDispatched { request: returned, .. })) if returned == request)
    );
    assert!(h.worker.state.interaction.inspections.is_empty());
}

#[test]
fn control_rechecks_epoch_before_dispatch_and_receipt_query_can_read_a_removed_node() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "control-recheck");
    seed(&mut h, &key);
    let target = seed_control(&mut h, &key);
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let mut request =
        pi::protocol::subagents::observation::new_steer_request(target, "kept draft".into())
            .unwrap();
    let handle = h
        .backend
        .command(Command::SteerSubagentObservation {
            lease: lease.clone(),
            request: request.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let discovery = h.issued("get_commands");
    let before = h.command_count("prompt");
    seed_observation(&mut h, &key, "replacement");
    reply_observation_discovery(
        &mut h,
        &key,
        lease.generation,
        &discovery,
        "octarium-subagents-steer",
    );
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Err(_))
    ));
    assert_eq!(h.command_count("prompt"), before);
    request.target.epoch = "replacement".into();
    request.receipt_only = true;
    h.worker
        .state
        .sessions
        .sessions
        .get_mut(&key.session)
        .unwrap()
        .conversation_mut()
        .subagent_observation
        .snapshot
        .as_mut()
        .unwrap()
        .roots
        .clear();
    let handle = h
        .backend
        .command(Command::SteerSubagentObservation {
            lease: lease.clone(),
            request: request.clone(),
        })
        .unwrap();
    h.worker.run_once();
    let discovery = h.issued("get_commands");
    reply_observation_discovery(
        &mut h,
        &key,
        lease.generation,
        &discovery,
        "octarium-subagents-steer",
    );
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Ok(CommandResult::ChildSteeringDispatched { request: returned, .. })) if returned == request)
    );
}
