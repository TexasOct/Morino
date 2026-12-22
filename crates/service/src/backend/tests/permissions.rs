//! Original completion, lifecycle and no-replay tests over the real Backend.
use octarium_agent_protocol::{
    AgentEnvelope, AgentEvent, AgentObservation, AgentProfile, AgentResponse, ResponsePayload,
    SessionOperation,
};
use octarium_api::{CommandResult, identity::RuntimeLease};
use octarium_domain::session::permission::{
    PermissionConsumerGuard, PermissionDecision, PermissionRequest,
};

use super::*;

struct PermissionsProfile;
impl AgentProfile for PermissionsProfile {
    fn identity(&self) -> octarium_agent_protocol::AgentIdentity {
        octarium_pi::test_support::FixtureProfile.identity()
    }
    fn capabilities(&self) -> octarium_agent_protocol::AgentCapabilities {
        octarium_pi::test_support::FixtureProfile
            .capabilities()
            .with(octarium_agent_protocol::Capability::Approvals)
    }
}
fn emit(h: &mut Harness, lease: &RuntimeLease, kind: AgentEvent) {
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        session_id: lease.session.session.clone(),
        generation: lease.generation,
        observation: AgentObservation::synthetic(),
        kind,
    });
    h.drain_runtime();
}
fn ready() -> (Harness, RuntimeLease, PermissionConsumerGuard) {
    let mut h = harness_with_agent_policy(None, None, None, None, Arc::new(PermissionsProfile));
    let key = open_and_attach(&mut h, "permission-owner");
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    emit(
        &mut h,
        &lease,
        AgentEvent::PermissionRequested(PermissionRequest::new(
            "p".into(),
            "tool".into(),
            "Confirm tool".into(),
            vec![],
        )),
    );
    let interest = h
        .backend
        .permission_consumer(&lease.session.workspace)
        .unwrap();
    (h, lease, interest)
}
fn pending() -> (
    Harness,
    RuntimeLease,
    octarium_api::RequestHandle<CommandResult>,
    String,
    PermissionConsumerGuard,
) {
    let (mut h, lease, interest) = ready();
    let handle = h
        .backend
        .command(Command::DecidePermission {
            lease: lease.clone(),
            request: "p".into(),
            decision: PermissionDecision::Cancel,
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    let receipt = h.issued("decide_permission");
    (h, lease, handle, receipt, interest)
}
fn ack(h: &mut Harness, lease: &RuntimeLease, receipt: &str, operation: SessionOperation) {
    emit(
        h,
        lease,
        AgentEvent::Response(Box::new(AgentResponse {
            id: Some(receipt.into()),
            command: Some(operation),
            success: true,
            error: None,
            payload: ResponsePayload::Ack,
            selection_metadata: None,
            output: None,
        })),
    );
}
#[test]
fn queued_or_unsent_permission_cannot_adopt_a_later_responding_epoch() {
    for wait_for_runtime in [false, true] {
        let (mut h, lease, interest) = ready();
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let handle = h
            .backend
            .command(Command::DecidePermission {
                lease: lease.clone(),
                request: "p".into(),
                decision: PermissionDecision::Cancel,
            })
            .unwrap();
        if wait_for_runtime {
            h.worker.run_once();
            assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        }
        drop(interest);
        assert!(matches!(h.backend.command(Command::DecidePermission {
            lease: lease.clone(), request: "p".into(), decision: PermissionDecision::Cancel,
        }), Err(error) if error.code == ErrorCode::Rejected));
        let _next = h
            .backend
            .permission_consumer(&lease.session.workspace)
            .unwrap();
        drop(held);
        h.worker.run_once();
        h.worker.expire_permission_decisions();
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Rejected)
        );
        assert_eq!(h.command_count("decide_permission"), 0);
        assert!(h.worker.state.interaction.permission_decisions.is_empty());
    }
}

#[test]
fn another_responder_cannot_keep_a_withdrawn_grants_unsent_decision_alive() {
    for wait_for_runtime in [false, true] {
        let (mut h, lease, interest) = ready();
        let _other = h
            .backend
            .permission_consumer(&lease.session.workspace)
            .unwrap();
        let epoch = h.backend.inner.permission_consumer.current();
        let owner = octarium_api::PermissionDecisionOwner::default();
        let command = Command::DecidePermission {
            lease: lease.clone(),
            request: "p".into(),
            decision: PermissionDecision::Cancel,
        };
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let handle = h
            .backend
            .permission_decision_command(command.clone(), owner.clone())
            .unwrap();
        if wait_for_runtime {
            h.worker.run_once();
            assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        }
        owner.revoke();
        drop(interest);
        assert_eq!(h.backend.inner.permission_consumer.current(), epoch);
        assert!(
            matches!(h.backend.permission_decision_command(command.clone(), owner),
            Err(error) if error.code == ErrorCode::Rejected)
        );
        drop(held);
        h.worker.run_once();
        h.worker.expire_permission_decisions();
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error))
            if error.code == ErrorCode::Rejected)
        );
        assert_eq!(h.command_count("decide_permission"), 0);
        assert!(h.worker.state.interaction.permission_decisions.is_empty());
        let other = h
            .backend
            .permission_decision_command(command, octarium_api::PermissionDecisionOwner::default())
            .unwrap();
        h.worker.run_once();
        assert_eq!(h.command_count("decide_permission"), 1);
        let receipt = h.issued("decide_permission");
        ack(&mut h, &lease, &receipt, SessionOperation::DecidePermission);
        assert!(matches!(
            other.try_poll().unwrap(),
            RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
        ));
    }
}

#[test]
fn a_withdrawn_grant_keeps_its_already_accepted_receipt_without_replay() {
    let (mut h, lease, _interest) = ready();
    let owner = octarium_api::PermissionDecisionOwner::default();
    let handle = h
        .backend
        .permission_decision_command(
            Command::DecidePermission {
                lease: lease.clone(),
                request: "p".into(),
                decision: PermissionDecision::Cancel,
            },
            owner.clone(),
        )
        .unwrap();
    h.worker.run_once();
    let receipt = h.issued("decide_permission");
    owner.revoke();
    h.worker.expire_permission_decisions();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("decide_permission"), 1);
    ack(&mut h, &lease, &receipt, SessionOperation::DecidePermission);
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(h.command_count("decide_permission"), 1);
}

#[test]
fn accepted_permission_keeps_no_replay_custody_after_responders_leave() {
    let (mut h, lease, handle, receipt, interest) = pending();
    drop(interest);
    let _next = h
        .backend
        .permission_consumer(&lease.session.workspace)
        .unwrap();
    h.worker.expire_permission_decisions();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.command_count("decide_permission"), 1);
    ack(&mut h, &lease, &receipt, SessionOperation::DecidePermission);
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(h.command_count("decide_permission"), 1);
}

#[test]
fn permission_wrong_verb_never_consumes_the_original_receipt() {
    let (mut h, lease, handle, receipt, _interest) = pending();
    ack(&mut h, &lease, &receipt, SessionOperation::Prompt);
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    assert_eq!(h.worker.state.interaction.permission_decisions.len(), 1);
    ack(&mut h, &lease, &receipt, SessionOperation::DecidePermission);
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(h.worker.state.interaction.permission_decisions.len(), 1);
    let replay = h
        .backend
        .command(Command::DecidePermission {
            lease: lease.clone(),
            request: "p".into(),
            decision: PermissionDecision::Cancel,
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(replay.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert_eq!(h.command_count("decide_permission"), 1);
    emit(
        &mut h,
        &lease,
        AgentEvent::PermissionSettled {
            request: "p".into(),
            timed_out: false,
        },
    );
    assert!(h.worker.state.interaction.permission_decisions.is_empty());
    assert!(
        h.worker.state.sessions.sessions[&lease.session.session]
            .settings
            .failure
            .is_none()
    );
}
#[test]
fn permission_deadline_retains_no_replay_custody_until_authoritative_settlement() {
    let (mut h, lease, handle, receipt, _interest) = pending();
    h.worker
        .expire_permission_decisions_at(std::time::Instant::now() + Duration::from_secs(31));
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert_eq!(h.worker.state.interaction.permission_decisions.len(), 1);
    ack(&mut h, &lease, &receipt, SessionOperation::DecidePermission);
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    let replay = h
        .backend
        .command(Command::DecidePermission {
            lease: lease.clone(),
            request: "p".into(),
            decision: PermissionDecision::Cancel,
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(replay.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert_eq!(h.command_count("decide_permission"), 1);
    emit(
        &mut h,
        &lease,
        AgentEvent::PermissionSettled {
            request: "p".into(),
            timed_out: true,
        },
    );
    assert!(h.worker.state.interaction.permission_decisions.is_empty());
    assert_eq!(
        h.worker.state.sessions.sessions[&lease.session.session].permission_timeout(),
        Some(&(lease.generation, "p".into()))
    );
}
#[test]
fn permission_mutex_contention_retains_original_completion_and_dispatches_once() {
    let (mut h, lease, _interest) = ready();
    let runtime = h.worker.state.services.runtime.test_runtime();
    let held = runtime.lock().unwrap();
    let handle = h
        .backend
        .command(Command::DecidePermission {
            lease: lease.clone(),
            request: "p".into(),
            decision: PermissionDecision::Cancel,
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    let query = h
        .backend
        .query(Query::RequestOutcome {
            request: handle.id().clone(),
        })
        .unwrap();
    h.worker.run_once();
    assert!(matches!(
        query.try_poll().unwrap(),
        RequestPoll::Ready(Ok(QueryResult::RequestOutcome(
            octarium_api::requests::RetainedOutcome::Pending(
                octarium_api::requests::RequestPhase::Executing
            )
        )))
    ));
    let duplicate = h
        .backend
        .command(Command::DecidePermission {
            lease: lease.clone(),
            request: "p".into(),
            decision: PermissionDecision::Cancel,
        })
        .unwrap();
    h.worker.run_once();
    assert!(
        matches!(duplicate.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::Busy)
    );
    for _ in 0..3 {
        h.worker.expire_permission_decisions();
    }
    assert_eq!(h.command_count("decide_permission"), 0);
    drop(held);
    h.worker.expire_permission_decisions();
    h.worker.expire_permission_decisions();
    assert_eq!(h.command_count("decide_permission"), 1);
    assert!(matches!(
        h.worker.pending_permission_outcome(handle.id()),
        Some(octarium_api::requests::RetainedOutcome::Pending(
            octarium_api::requests::RequestPhase::DownstreamAccepted
        ))
    ));
    let receipt = h.issued("decide_permission");
    ack(&mut h, &lease, &receipt, SessionOperation::Prompt);
    assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
    ack(&mut h, &lease, &receipt, SessionOperation::DecidePermission);
    assert!(matches!(
        handle.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Applied { .. }))
    ));
    assert_eq!(h.command_count("decide_permission"), 1);
    emit(
        &mut h,
        &lease,
        AgentEvent::PermissionSettled {
            request: "p".into(),
            timed_out: false,
        },
    );
    assert!(h.worker.state.interaction.permission_decisions.is_empty());
}

#[test]
fn unsent_permission_deadline_or_retirement_never_dispatches_after_contention() {
    for retire in [false, true] {
        let (mut h, lease, _interest) = ready();
        let runtime = h.worker.state.services.runtime.test_runtime();
        let held = runtime.lock().unwrap();
        let handle = h
            .backend
            .command(Command::DecidePermission {
                lease,
                request: "p".into(),
                decision: PermissionDecision::Cancel,
            })
            .unwrap();
        h.worker.run_once();
        assert!(matches!(handle.try_poll().unwrap(), RequestPoll::Pending));
        if retire {
            h.worker.begin_retirement();
        } else {
            h.worker.expire_permission_decisions_at(
                std::time::Instant::now() + Duration::from_secs(31),
            );
        }
        let expected = if retire {
            ErrorCode::Closed
        } else {
            ErrorCode::DeadlineExceeded
        };
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected)
        );
        assert!(h.worker.state.interaction.permission_decisions.is_empty());
        drop(held);
        h.worker.expire_permission_decisions();
        assert_eq!(h.command_count("decide_permission"), 0);
    }
}

#[test]
fn unsent_permission_revalidates_owner_generation_and_request_before_dispatch() {
    for ending in ["close", "generation", "settled"] {
        let (mut h, lease, _interest) = ready();
        let runtime = h.worker.state.services.runtime.test_runtime();
        let mut held = runtime.lock().unwrap();
        let handle = h
            .backend
            .command(Command::DecidePermission {
                lease: lease.clone(),
                request: "p".into(),
                decision: PermissionDecision::Cancel,
            })
            .unwrap();
        h.worker.run_once();
        match ending {
            "close" => {
                let resource = h
                    .worker
                    .state
                    .sessions
                    .sessions
                    .get_mut(&lease.session.session)
                    .unwrap();
                resource.set_runtime_state(crate::domain::RuntimeState::Running);
                resource.prepare_workspace_switch(73).unwrap();
            }
            "generation" => {
                *held.running.get_mut(&lease.session.session).unwrap() += 1;
            }
            "settled" => {
                h.worker
                    .state
                    .sessions
                    .sessions
                    .get_mut(&lease.session.session)
                    .unwrap()
                    .route_runtime_event(AgentEnvelope {
                        session_id: lease.session.session.clone(),
                        generation: lease.generation,
                        observation: AgentObservation::synthetic(),
                        kind: AgentEvent::PermissionSettled {
                            request: "p".into(),
                            timed_out: true,
                        },
                    });
            }
            _ => unreachable!(),
        }
        drop(held);
        h.worker.expire_permission_decisions();
        let expected = match ending {
            "close" => ErrorCode::Stopping,
            "generation" => ErrorCode::StaleGeneration,
            "settled" => ErrorCode::Rejected,
            _ => unreachable!(),
        };
        assert!(
            matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == expected),
            "{ending}"
        );
        assert!(h.worker.state.interaction.permission_decisions.is_empty());
        assert_eq!(h.command_count("decide_permission"), 0);
    }
}

#[test]
fn permission_ack_cannot_win_after_the_owner_prepares_to_close() {
    let (mut h, lease, handle, receipt, _interest) = pending();
    let resource = h
        .worker
        .state
        .sessions
        .sessions
        .get_mut(&lease.session.session)
        .unwrap();
    resource.set_runtime_state(crate::domain::RuntimeState::Running);
    resource.prepare_workspace_switch(73).unwrap();
    ack(&mut h, &lease, &receipt, SessionOperation::DecidePermission);
    assert!(
        matches!(handle.try_poll().unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::UnknownOutcome)
    );
    assert_eq!(h.command_count("decide_permission"), 1);
}
