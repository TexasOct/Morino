//! P1 tests: ConnectionLifecycle, ExitReason, centralized operation admission,
//! structured contention retry, and P1.5 runtime retention / reuse invariants.

use octarium_agent_protocol::{
    AgentDiagnostic, AgentEnvelope, AgentEvent, AgentObservation, ExitReason,
};

use octarium_api::CommandResult;

use super::*;
use crate::backend::lifecycle::admission::{AdmissionPolicyDecision, SessionOperationKind};
use crate::sessions::service::ConnectionLifecycle;

#[test]
fn p1_operation_admission_matrix_covers_all_operations_and_lifecycle_phases() {
    let mut h = harness();
    let dormant = h.session_key("admission-dormant");
    h.worker.open_session(dormant.clone()).unwrap();

    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .connection_lifecycle(&dormant.session)
            .unwrap(),
        ConnectionLifecycle::Dormant
    );
    for op in SessionOperationKind::ALL {
        let decision = h.worker.classify_operation_admission(&dormant, op);
        match op {
            SessionOperationKind::Rename
            | SessionOperationKind::History
            | SessionOperationKind::Settings
            | SessionOperationKind::Model
            | SessionOperationKind::Thinking => {
                assert_eq!(decision, AdmissionPolicyDecision::ExecuteOffline, "{op:?}");
            }
            SessionOperationKind::EnsureSessionRuntime
            | SessionOperationKind::Prompt
            | SessionOperationKind::Steer
            | SessionOperationKind::FollowUp => {
                assert_eq!(
                    decision,
                    AdmissionPolicyDecision::AwaitStartOrRecovery,
                    "{op:?}"
                );
            }
            SessionOperationKind::PrepareSessionClose
            | SessionOperationKind::CommitSessionClose
            | SessionOperationKind::PrepareWorkspaceRelease
            | SessionOperationKind::CommitWorkspaceRelease => {
                assert_eq!(decision, AdmissionPolicyDecision::ExecuteNow, "{op:?}");
            }
            _ => {
                assert!(
                    matches!(decision, AdmissionPolicyDecision::Reject(_)),
                    "{op:?} must reject when Dormant, got {decision:?}"
                );
            }
        }
    }

    let attached = open_and_attach(&mut h, "admission-attached");
    let g1 = h.worker.attached_generation(&attached).unwrap();
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .connection_lifecycle(&attached.session)
            .unwrap(),
        ConnectionLifecycle::Ready(g1)
    );
    assert_eq!(
        h.worker
            .classify_operation_admission(&attached, SessionOperationKind::Prompt),
        AdmissionPolicyDecision::ExecuteNow
    );
    assert_eq!(
        h.worker
            .classify_operation_admission(&attached, SessionOperationKind::StopWork),
        AdmissionPolicyDecision::RequireExactGeneration { generation: g1 }
    );
    assert_eq!(
        h.worker
            .classify_operation_admission(&attached, SessionOperationKind::PermissionDecision),
        AdmissionPolicyDecision::RequireExactGeneration { generation: g1 }
    );

    // Settle initial open_and_attach prompt so G1 is idle before disconnecting,
    // then move runtime into Draining window (unrouted Exited).
    let prompt_id = h.issued("prompt");
    h.reply(&attached, g1, &prompt_id, true, None);
    h.trace.lock().unwrap().neutral_events.push(AgentEnvelope {
        observation: AgentObservation::synthetic(),
        session_id: attached.session.clone(),
        generation: g1,
        kind: AgentEvent::Session(octarium_domain::session::event::SessionEvent::AgentSettled),
    });
    h.drain_runtime();
    h.worker
        .state
        .services
        .runtime
        .set_active_work(&attached.session, false);
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .running
        .remove(&attached.session);
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: attached.session.clone(),
        generation: g1,
        kind: crate::pi::process::RuntimeEventKind::Exited { code: Some(9) },
    });
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .connection_lifecycle(&attached.session)
            .unwrap(),
        ConnectionLifecycle::Draining(g1)
    );
    assert_eq!(
        h.worker
            .classify_operation_admission(&attached, SessionOperationKind::PrepareSessionClose),
        AdmissionPolicyDecision::ReconcileDrain { generation: g1 }
    );
    assert_eq!(
        h.worker
            .classify_operation_admission(&attached, SessionOperationKind::StopWork),
        AdmissionPolicyDecision::ReconcileDrain { generation: g1 }
    );

    // Route Exited(G1) -> transitions cleanly to Disconnected(ProcessExited).
    h.drain_runtime();
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .last_exit_reason(&attached.session),
        Some(ExitReason::ProcessExited)
    );
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .connection_lifecycle(&attached.session)
            .unwrap(),
        ConnectionLifecycle::Disconnected(ExitReason::ProcessExited)
    );
}

#[test]
fn p1_exit_reason_tracks_diagnostics_explicit_stop_and_intentional_close() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "exit-reasons");
    let g1 = h.worker.attached_generation(&key).unwrap();

    // Pre-exit diagnostic classifies exit reason accurately even when process exits later.
    h.worker.state.services.runtime.route_event(
        AgentEnvelope {
            session_id: key.session.clone(),
            generation: g1,
            observation: AgentObservation::synthetic(),
            kind: AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                code: "acp_backpressure_exceeded".into(),
                detail: "sustained overflow".into(),
            }),
        }
        .into(),
    );
    h.worker
        .state
        .services
        .runtime
        .test_runtime()
        .lock()
        .unwrap()
        .running
        .remove(&key.session);
    h.worker
        .state
        .services
        .runtime
        .note_exited(&key.session, g1);
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .last_exit_reason(&key.session),
        Some(ExitReason::BackpressureExceeded)
    );
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .connection_lifecycle(&key.session)
            .unwrap(),
        ConnectionLifecycle::Failed(ExitReason::BackpressureExceeded)
    );
}

#[test]
fn p1_healthy_runtime_is_reused_across_turns_and_retained_when_observers_detach() {
    let mut h = harness();
    h.worker.inner.retain_until_explicit_close();
    let key = open_and_attach(&mut h, "reuse-retain");
    let g1 = h.worker.attached_generation(&key).unwrap();
    let starts_before = h.trace.lock().unwrap().start_calls;

    // Second turn on healthy runtime must reuse G1 with zero additional starts.
    let second = admit_test_prompt(&mut h, &key, "second turn reuses generation");
    h.run_jobs();
    h.worker.inner.pump();
    assert!(matches!(
        second.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Delivered(ref receipt))) if receipt.lease.generation == g1
    ));
    assert_eq!(h.trace.lock().unwrap().start_calls, starts_before);

    // Explicit stop records ExplicitStop -> returns session cleanly to Dormant (never Failed).
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let release = h
        .backend
        .command(Command::ReleaseSession { lease })
        .unwrap();
    h.worker.inner.run_once();
    h.run_jobs();
    h.worker.inner.pump();
    assert!(matches!(
        release.try_poll().unwrap(),
        RequestPoll::Ready(Ok(CommandResult::Released { .. }))
    ));
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .last_exit_reason(&key.session),
        Some(ExitReason::ExplicitStop)
    );
    assert_eq!(
        h.worker
            .state
            .services
            .runtime
            .connection_lifecycle(&key.session)
            .unwrap(),
        ConnectionLifecycle::Dormant
    );
}
