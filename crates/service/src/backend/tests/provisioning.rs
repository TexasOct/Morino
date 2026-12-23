//! Real durable winner -> concrete local intake -> exact positive native ACK.
use std::time::Instant;

use octarium_agent_protocol::{AgentObservation, AgentResponse, ResponsePayload, SessionOperation};
use octarium_api::{
    BackendError,
    identity::{RuntimeLease, SessionKey},
    workspace::{drafts::*, provisioning::*},
};
use octarium_pi::{process::RuntimeEventKind, test_support::FixtureProfile};
use octarium_store::workspaces::{WorkspaceDispatchAdmission, WorkspaceDispatchWinner};

use super::{super::ReservedPromptAcceptance, *};

mod startup;

struct Policy;
impl WorkspaceReservationPreflight for Policy {
    fn validate_session(
        &self,
        _: &str,
        _: &WorkspaceDraftSettings,
        _: &WorkspaceDraftPayload,
    ) -> Result<(), BackendError> {
        Ok(())
    }
}

fn fresh_fixture() -> (Harness, WorkspaceReservationRecord) {
    let mut h = harness();
    let registry = h.worker.state.services.registry.clone();
    let project = registry.snapshot().projects[0].id.clone();
    let record = registry
        .reserve_workspace_original(
            WorkspaceReservationRequest {
                client: WorkspaceProvisioningClient::parse("local-intake-test").unwrap(),
                workspace: WorkspaceId::new(),
                session: SessionId::new("reserved-local-session"),
                intent: WorkspaceDraftIntent {
                    operation: WorkspaceProvisioningId::parse("b".repeat(48)).unwrap(),
                    draft: WorkspaceDraftId::generate().unwrap(),
                    source_revision: 1,
                    target: WorkspaceDraftTarget {
                        worktree_base: None,
                        backend: h.workspace.backend.clone(),
                        project,
                        agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
                        settings: WorkspaceDraftSettings {
                            model: Some(WorkspaceDraftModel {
                                provider: "p".into(),
                                id: "m".into(),
                            }),
                            thinking: Some("high".into()),
                            options: Vec::new(),
                        },
                    },
                    payload: WorkspaceDraftPayload {
                        text: "original reserved text".into(),
                        attachments: Vec::new(),
                    },
                },
            },
            &Policy,
        )
        .unwrap();
    h.workspace = record.destination.workspace.clone();
    let runtime = RuntimeService::with_runtime(
        super::super::allocate_service_id(h.workspace.backend.clone()),
        FakeRuntime {
            trace: h.trace.clone(),
            ..Default::default()
        },
        WorkerSpawner::queued(h.jobs.clone()),
        h._dir.path().join("sessions"),
    )
    .with_agent_profile(Some(Arc::new(FixtureProfile)));
    let config = LocalBackendConfig {
        backend_id: h.workspace.backend.clone(),
        workspace: h.workspace.clone(),
        capabilities: h.backend.inner.identity.capabilities.clone(),
        offline_reader: Arc::new(|_| {
            Ok(serde_json::from_value(serde_json::json!({
            "models":[{"provider":"p","id":"m","name":"Model","reasoning":true}],
            "capabilities":[{"model":{"provider":"p","modelId":"m"},"levels":["off","low","high"],"defaultThinking":"high","continuationThinking":"high","isVirtual":false}],
            "default":{"model":{"provider":"p","modelId":"m"},"thinking":"high"}
        })).unwrap())
        }),
    };
    let files = FileServiceAdapter::new(
        WorkspaceService::for_workspace(&h.project_root, h.workspace.workspace.clone()).unwrap(),
        h.workspace.clone(),
    );
    let (backend, worker) = LocalBackend::new(config, runtime, files, registry);
    h.backend = backend;
    h.worker = FixtureWorker {
        inner: worker,
        jobs: h.jobs.clone(),
    };
    (h, record)
}

fn fixture() -> (Harness, WorkspaceReservationRecord, RuntimeLease, u64) {
    let (mut h, record) = fresh_fixture();
    // Fixture only: attach an existing runtime through ordinary production
    // opening/settings. The reserved intake itself never opens or starts it.
    let key = open_and_attach(&mut h, &record.destination.session.0);
    let initial = h.issued("prompt");
    ack(
        &mut h,
        &key,
        &initial,
        true,
        ResponsePayload::Prompt { queued: false },
    );
    h.drain_runtime();
    let lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let incarnation = h
        .worker
        .state
        .sessions
        .opening
        .snapshot(&key.session)
        .unwrap()
        .incarnation;
    (h, record, lease, incarnation)
}

fn winner(h: &Harness, record: &WorkspaceReservationRecord) -> WorkspaceDispatchWinner {
    let WorkspaceDispatchAdmission::Won(winner) = h
        .worker
        .state
        .services
        .registry
        .arm_workspace_dispatch(record)
        .unwrap()
    else {
        panic!("new winner")
    };
    winner
}

fn ack(
    h: &mut Harness,
    key: &SessionKey,
    request: &str,
    success: bool,
    payload: ResponsePayload,
) -> bool {
    let generation = h.worker.attached_generation(key).unwrap();
    h.worker.project_session_response(
        &key.session,
        generation,
        AgentResponse {
            id: Some(request.into()),
            command: Some(SessionOperation::Prompt),
            success,
            error: (!success).then(|| "original native denial".into()),
            payload,
            selection_metadata: None,
            output: None,
        },
    )
}

fn dispatch(
    h: &mut Harness,
    record: &WorkspaceReservationRecord,
    lease: &RuntimeLease,
    incarnation: u64,
) -> ReservedPromptAcceptance {
    let original = h
        .backend
        .dispatch_reserved_prompt(lease.clone(), incarnation, winner(h, record))
        .unwrap();
    h.worker.inner.pump(); // mirrors actual settings and admits, never sends inline
    original
}

#[test]
fn reserved_local_intake_waits_for_exact_positive_native_ack_not_transport() {
    let (mut h, record, lease, incarnation) = fixture();
    let before = h.command_count("prompt");
    let starts = h.trace.lock().unwrap().start_calls;
    let original = dispatch(&mut h, &record, &lease, incarnation);
    assert_eq!(h.command_count("prompt"), before);
    h.run_jobs();
    h.worker.inner.pump();
    let request = h.issued("prompt");
    assert_eq!(h.command_count("prompt"), before + 1);
    assert!(
        original.try_poll().unwrap().is_none(),
        "transport is not native acceptance"
    );
    for (generation, verb, payload) in [
        (
            lease.generation + 1,
            Some(SessionOperation::Prompt),
            ResponsePayload::Prompt { queued: false },
        ),
        (
            lease.generation,
            None,
            ResponsePayload::Prompt { queued: false },
        ),
        (
            lease.generation,
            Some(SessionOperation::ReadSelection),
            ResponsePayload::Prompt { queued: false },
        ),
        (
            lease.generation,
            Some(SessionOperation::Prompt),
            ResponsePayload::Other,
        ),
    ] {
        h.worker.project_session_response(
            &lease.session.session,
            generation,
            AgentResponse {
                id: Some(request.clone()),
                command: verb,
                success: true,
                error: None,
                payload,
                selection_metadata: None,
                output: None,
            },
        );
        assert!(original.try_poll().unwrap().is_none());
    }
    assert!(ack(
        &mut h,
        &lease.session,
        &request,
        true,
        ResponsePayload::Prompt { queued: true }
    ));
    let accepted = original.try_poll().unwrap().unwrap().unwrap();
    assert_eq!(accepted.lease(), &lease);
    assert_eq!(accepted.opening_incarnation(), incarnation);
    assert_eq!(accepted.request_id(), request);
    assert_eq!(accepted.armed().operation, record.original.intent.operation);
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), before + 1);
    assert_eq!(h.trace.lock().unwrap().start_calls, starts);
    assert!(matches!(
        h.worker
            .state
            .services
            .registry
            .arm_workspace_dispatch(&record)
            .unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
}

#[test]
fn reserved_local_intake_early_ack_is_held_until_the_exact_transport_receipt_is_registered() {
    let (mut h, record, lease, incarnation) = fixture();
    let original = dispatch(&mut h, &record, &lease, incarnation);
    // The newest job is the actual one-shot send. Run it ahead of an older
    // runtime poll so that the ACK is physically polled before backend receipt
    // collection, rather than merely enqueued ahead of it.
    h.jobs
        .lock()
        .unwrap()
        .pop_back()
        .expect("reserved send job")();
    let request = h.issued("prompt");
    h.trace.lock().unwrap().events.push(RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: lease.session.session.clone(),
        generation: lease.generation,
        kind: RuntimeEventKind::Record(octarium_pi::protocol::decode_record(
            serde_json::json!({"type":"response","id":request,"command":"prompt","success":true,"data":{"queued":false}}),
        )),
    });
    h.run_jobs();
    assert!(
        h.trace.lock().unwrap().events.is_empty(),
        "actual runtime poll must have taken the early ACK"
    );
    assert!(original.try_poll().unwrap().is_none());
    h.worker.inner.pump();
    let accepted = original.try_poll().unwrap().unwrap().unwrap();
    assert_eq!(accepted.lease(), &lease);
    assert_eq!(accepted.request_id(), request);
    assert_eq!(accepted.opening_incarnation(), incarnation);
    assert_eq!(accepted.armed().operation, record.original.intent.operation);
}

#[test]
fn reserved_local_intake_deadlines_never_authorize_late_send_or_acceptance() {
    for phase in ["queued", "scheduled", "delivered", "late_response"] {
        let (mut h, record, lease, incarnation) = fixture();
        let before = h.command_count("prompt");
        let original = h
            .backend
            .dispatch_reserved_prompt(lease.clone(), incarnation, winner(&h, &record))
            .unwrap();
        if phase != "queued" {
            h.worker.inner.pump();
        }
        if matches!(phase, "delivered" | "late_response") {
            h.run_jobs();
            h.worker.inner.pump();
        }
        h.worker.expire_reserved_intake_for_test();
        if phase == "late_response" {
            // Expire between the collection pass and response projection.
            let request = h.issued("prompt");
            ack(
                &mut h,
                &lease.session,
                &request,
                true,
                ResponsePayload::Prompt { queued: false },
            );
        } else if phase == "queued" {
            h.worker.inner.pump();
        } else {
            h.worker.collect_reserved_acceptance();
        }
        let error = original.try_poll().unwrap().unwrap().unwrap_err();
        assert_eq!(
            error.code,
            if phase == "queued" {
                ErrorCode::DeadlineExceeded
            } else {
                ErrorCode::UnknownOutcome
            },
            "{phase}"
        );
        h.drain_runtime();
        assert_eq!(
            h.command_count("prompt"),
            before + usize::from(matches!(phase, "delivered" | "late_response")),
            "{phase}"
        );
        assert!(matches!(
            h.worker
                .state
                .services
                .registry
                .arm_workspace_dispatch(&record)
                .unwrap(),
            WorkspaceDispatchAdmission::AlreadyArmed(_)
        ));
    }
}

#[test]
fn reserved_local_intake_timeout_retains_exact_late_response_custody_without_replay() {
    for (success, collected_before_timeout) in [(false, true), (true, true), (true, false)] {
        let (mut h, record, lease, incarnation) = fixture();
        let before = h.command_count("prompt");
        let original = dispatch(&mut h, &record, &lease, incarnation);
        h.run_jobs();
        if collected_before_timeout {
            h.worker.inner.pump();
        }
        let request = h.issued("prompt");
        h.worker.expire_reserved_intake_for_test();
        h.worker.collect_reserved_acceptance();
        assert_eq!(
            original.try_poll().unwrap().unwrap().unwrap_err().code,
            ErrorCode::UnknownOutcome
        );
        // The real worker must still register a delivered result that arrived
        // after observer timeout, rather than free its original response fence.
        h.worker.inner.pump();
        h.worker.collect_reserved_acceptance();
        assert_eq!(h.worker.state.sessions.reserved_prompts.len(), 1);
        assert_eq!(
            h.worker
                .state
                .services
                .runtime
                .note_settled(&lease, Instant::now())
                .unwrap_err()
                .code,
            ErrorCode::Busy,
            "uncertain native execution must still prevent idle release"
        );
        for (command, payload) in [
            (
                Some(SessionOperation::ReadSelection),
                ResponsePayload::Prompt { queued: false },
            ),
            (Some(SessionOperation::Prompt), ResponsePayload::Other),
        ] {
            assert!(!h.worker.project_session_response(
                &lease.session.session,
                lease.generation,
                AgentResponse {
                    id: Some(request.clone()),
                    command,
                    success: true,
                    error: None,
                    payload,
                    selection_metadata: None,
                    output: None,
                },
            ));
            assert!(
                h.worker
                    .state
                    .services
                    .runtime
                    .test_pending_command(&lease.session.session, &request)
                    .is_some()
            );
            assert_eq!(h.worker.state.sessions.reserved_prompts.len(), 1);
        }
        assert!(ack(
            &mut h,
            &lease.session,
            &request,
            success,
            if success {
                ResponsePayload::Prompt { queued: false }
            } else {
                ResponsePayload::Other
            },
        ));
        assert!(h.worker.state.sessions.reserved_prompts.is_empty());
        assert!(
            h.worker
                .state
                .services
                .runtime
                .test_pending_command(&lease.session.session, &request)
                .is_none()
        );
        assert_eq!(
            original.try_poll().unwrap_err().code,
            ErrorCode::UnknownOutcome,
            "late native evidence must not rewrite the timed-out observer"
        );
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), before + 1);
        assert!(matches!(
            h.worker
                .state
                .services
                .registry
                .arm_workspace_dispatch(&record)
                .unwrap(),
            WorkspaceDispatchAdmission::AlreadyArmed(_)
        ));
    }
}

#[test]
fn reserved_local_intake_native_rejection_retains_reason_without_replay() {
    let (mut h, record, lease, incarnation) = fixture();
    let original = dispatch(&mut h, &record, &lease, incarnation);
    h.run_jobs();
    h.worker.inner.pump();
    let request = h.issued("prompt");
    ack(
        &mut h,
        &lease.session,
        &request,
        false,
        ResponsePayload::Other,
    );
    let error = original.try_poll().unwrap().unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Rejected);
    assert_eq!(error.detail, "original native denial");
    let count = h.command_count("prompt");
    h.drain_runtime();
    assert_eq!(h.command_count("prompt"), count);
}

#[test]
fn reserved_local_intake_stale_opening_refuses_without_send_and_observer_drop_does_not_retry() {
    for stale in [true, false] {
        let (mut h, record, lease, incarnation) = fixture();
        let before = h.command_count("prompt");
        let original = dispatch(&mut h, &record, &lease, incarnation + u64::from(stale));
        if stale {
            assert_eq!(
                original.try_poll().unwrap().unwrap().unwrap_err().code,
                ErrorCode::Busy
            );
        } else {
            drop(original);
        }
        h.drain_runtime();
        assert_eq!(h.command_count("prompt"), before + usize::from(!stale));
        assert!(matches!(
            h.worker
                .state
                .services
                .registry
                .arm_workspace_dispatch(&record)
                .unwrap(),
            WorkspaceDispatchAdmission::AlreadyArmed(_)
        ));
    }
}

#[test]
fn reserved_local_intake_close_reopen_cannot_accept_an_old_native_ack_for_a_new_owner() {
    let (mut h, record, lease, incarnation) = fixture();
    let key = lease.session.clone();
    let old_owner = h.worker.state.sessions.sessions[&key.session].retained_owner();
    let original = dispatch(&mut h, &record, &lease, incarnation);
    h.run_jobs();
    h.worker.inner.pump();
    let old_request = h.issued("prompt");
    let prepare = h
        .backend
        .command(Command::PrepareSessionClose {
            session: key.clone(),
        })
        .unwrap();
    h.worker.inner.run_once();
    let RequestPoll::Ready(Ok(octarium_api::CommandResult::SessionClosePrepared { token, .. })) =
        prepare.try_poll().unwrap()
    else {
        panic!("actual attached preparation")
    };
    let close = h
        .backend
        .command(Command::CommitSessionClose { token })
        .unwrap();
    h.worker.inner.run_once();
    h.drain_runtime();
    assert!(
        matches!(close.try_poll().unwrap(), RequestPoll::Ready(Ok(octarium_api::CommandResult::Released { lease: closed })) if closed == lease)
    );
    assert_eq!(
        original.try_poll().unwrap().unwrap().unwrap_err().code,
        ErrorCode::UnknownOutcome
    );
    assert!(!h.worker.state.sessions.contains(&key.session));
    let reopened = open_and_attach(&mut h, &key.session.0);
    let bootstrap = h.issued("prompt");
    ack(
        &mut h,
        &reopened,
        &bootstrap,
        true,
        ResponsePayload::Prompt { queued: false },
    );
    h.drain_runtime();
    let new_lease = h.worker.state.services.runtime.lease(&key.session).unwrap();
    let new_incarnation = h
        .worker
        .state
        .sessions
        .opening
        .snapshot(&key.session)
        .unwrap()
        .incarnation;
    assert_ne!(new_lease.generation, lease.generation);
    assert_ne!(new_incarnation, incarnation);
    assert!(
        !old_owner.same_owner(&h.worker.state.sessions.sessions[&key.session].retained_owner())
    );
    let settings = h.settings_snapshot(&key);
    let count = h.command_count("prompt");
    h.worker.project_session_response(
        &key.session,
        lease.generation,
        AgentResponse {
            id: Some(old_request),
            command: Some(SessionOperation::Prompt),
            success: true,
            error: None,
            payload: ResponsePayload::Prompt { queued: false },
            selection_metadata: None,
            output: None,
        },
    );
    h.drain_runtime();
    assert_eq!(
        h.worker.state.services.runtime.lease(&key.session).unwrap(),
        new_lease
    );
    assert_eq!(
        h.worker
            .state
            .sessions
            .opening
            .snapshot(&key.session)
            .unwrap()
            .incarnation,
        new_incarnation
    );
    assert_eq!(h.settings_snapshot(&key), settings);
    assert_eq!(h.command_count("prompt"), count);
    assert!(matches!(
        h.worker
            .state
            .services
            .registry
            .arm_workspace_dispatch(&record)
            .unwrap(),
        WorkspaceDispatchAdmission::AlreadyArmed(_)
    ));
}

#[test]
fn reserved_local_intake_retirement_settles_queued_and_inflight_originals_without_replay() {
    for scheduled in [false, true] {
        let (mut h, record, lease, incarnation) = fixture();
        let before = h.command_count("prompt");
        let original = h
            .backend
            .dispatch_reserved_prompt(lease, incarnation, winner(&h, &record))
            .unwrap();
        if scheduled {
            h.worker.inner.pump();
        }
        h.backend.begin_retirement().unwrap();
        h.worker.inner.begin_retirement();
        let error = original.try_poll().unwrap().unwrap().unwrap_err();
        assert_eq!(
            error.code,
            if scheduled {
                ErrorCode::UnknownOutcome
            } else {
                ErrorCode::Closed
            }
        );
        h.run_jobs();
        h.worker.inner.pump();
        assert_eq!(h.command_count("prompt"), before);
        assert!(h.worker.inner.finish_retirement().unwrap());
    }
}
