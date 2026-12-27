//! Reserve/Inspect transport over the real store, including refusal non-effects.
use std::{path::Path, process::Command, sync::Arc};

use morino_api::{
    BackendError, BackendId, ErrorCode, ServiceId,
    workspace::{
        drafts::{
            WorkspaceDraftAgent, WorkspaceDraftAttachment, WorkspaceDraftId, WorkspaceDraftIntent,
            WorkspaceDraftModel, WorkspaceDraftPayload, WorkspaceDraftSettings,
            WorkspaceDraftTarget, WorkspaceProvisioningId,
        },
        provisioning::{
            WorkspaceProvisioningClient, WorkspaceReservationPreflight, WorkspaceReservationRecord,
            WorkspaceReservationRequest, WorkspaceReservationState,
        },
    },
};
use morino_domain::{
    SessionId,
    workspace::{ProjectId, WorkspaceId},
};
use morino_protocol::{OperationName, OperationRequest, Outcome, RequestId};
use morino_wire::{
    WIRE_SCHEMA_VERSION,
    ids::{WireBackendId, WireServiceId},
    workspace::provisioning::{
        FEATURE_WORKSPACE_PROVISIONING_RESERVE, OPERATION_WORKSPACE_PROVISIONING,
        WireWorkspaceProvisioningAction, WireWorkspaceProvisioningReply,
        WireWorkspaceProvisioningRequest, WireWorkspaceReservationRecord,
    },
};

use super::*;
use crate::backend::state::DaemonState;

struct Allow;
impl WorkspaceReservationPreflight for Allow {
    fn validate_session(
        &self,
        agent: &str,
        _settings: &WorkspaceDraftSettings,
        _payload: &WorkspaceDraftPayload,
    ) -> Result<(), BackendError> {
        if agent == "agent" {
            Ok(())
        } else {
            Err(BackendError::new(
                ErrorCode::Unsupported,
                "fixture has no such agent",
            ))
        }
    }
}

struct Reject;
impl WorkspaceReservationPreflight for Reject {
    fn validate_session(
        &self,
        _agent: &str,
        _settings: &WorkspaceDraftSettings,
        _payload: &WorkspaceDraftPayload,
    ) -> Result<(), BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "fixture policy is unavailable",
        ))
    }
}

fn fixture() -> (tempfile::TempDir, DaemonState) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let (dir, state, _) = super::super::tests::fixture_with_dependencies(
        dir,
        root,
        crate::agents::fixture_dependencies(),
    );
    (dir, state)
}

pub(super) fn project(state: &DaemonState) -> ProjectId {
    state
        .registry_snapshot()
        .unwrap()
        .to_api()
        .unwrap()
        .projects[0]
        .id
        .clone()
}

pub(super) fn request(
    state: &DaemonState,
    project: ProjectId,
    workspace: &str,
    session: &str,
) -> WorkspaceReservationRequest {
    WorkspaceReservationRequest {
        client: state.provisioning_client(),
        intent: WorkspaceDraftIntent {
            operation: WorkspaceProvisioningId::generate().unwrap(),
            draft: WorkspaceDraftId::generate().unwrap(),
            source_revision: 7,
            target: WorkspaceDraftTarget {
                worktree_base: None,
                backend: state.service.backend.clone(),
                project,
                agent: WorkspaceDraftAgent::Session {
                    agent: "agent".into(),
                },
                settings: WorkspaceDraftSettings {
                    model: Some(WorkspaceDraftModel {
                        provider: "provider".into(),
                        id: "model".into(),
                    }),
                    thinking: Some("high".into()),
                    options: Vec::new(),
                },
            },
            payload: WorkspaceDraftPayload {
                text: "hello".into(),
                attachments: vec![
                    WorkspaceDraftAttachment::TextFile {
                        name: "first.txt".into(),
                        text: "one".into(),
                    },
                    WorkspaceDraftAttachment::TextFile {
                        name: "first.txt".into(),
                        text: "one".into(),
                    },
                ],
            },
        },
        workspace: WorkspaceId::parse(workspace).unwrap(),
        session: SessionId::new(session),
    }
}

fn reserve(
    state: &DaemonState,
    request: WorkspaceReservationRequest,
) -> Result<WorkspaceReservationRecord, WireBackendError> {
    state.reserve_workspace(request)
}

#[test]
fn reserve_returns_durable_membership_facts_and_exact_duplicates_reread() {
    let (_dir, state) = fixture();
    state.set_provisioning_preflight(Arc::new(Allow));
    let request = request(
        &state,
        project(&state),
        "reserved-workspace",
        "reserved-session",
    );
    let record = reserve(&state, request.clone()).unwrap();
    record.validate().unwrap();
    assert_eq!(record.state, WorkspaceReservationState::Reserved);
    assert_eq!(record.original, request);
    assert_eq!(
        record.destination.workspace.workspace.as_str(),
        "reserved-workspace"
    );
    assert_eq!(record.destination.session.0, "reserved-session");
    assert_eq!(record.original.intent.payload.attachments.len(), 2);

    // Historical reads do not consult policy, even when it is unavailable now.
    state.set_provisioning_preflight(Arc::new(Reject));
    assert_eq!(reserve(&state, request.clone()).unwrap(), record);

    let mut changed = request;
    changed.intent.payload.text = "different".into();
    let error = reserve(&state, changed).unwrap_err();
    assert_eq!(error.code, WireErrorCode::Conflict);

    let surface_snap = state
        .surface
        .snapshot(morino_domain::workspace::ClientFormFactor::Desktop);
    let ws_tabs = surface_snap
        .workspaces
        .get(&record.destination.workspace.workspace)
        .expect("provisioned workspace must be registered in SurfaceService");
    assert!(
        ws_tabs.contains(&morino_domain::workspace::SyncedTabKey::Session {
            session: record.destination.session.clone(),
        }),
        "provisioned session must appear in SurfaceService tabs"
    );
}

#[test]
fn reserve_refuses_unregistered_project_and_missing_policy_without_allocating() {
    let (_dir, state) = fixture();
    let missing_project =
        ProjectId::from_persisted_path(Path::new("/tmp/morino-unregistered-project")).unwrap();
    let unregistered = request(
        &state,
        missing_project,
        "unregistered-workspace",
        "unregistered",
    );
    let error = reserve(&state, unregistered.clone()).unwrap_err();
    assert_eq!(error.code, WireErrorCode::NotFound);

    // No test override: the host has no successful settings cache, so the real
    // trusted preflight refuses rather than fabricating an allowance.
    let refused = request(
        &state,
        project(&state),
        "uncached-workspace",
        "uncached-session",
    );
    let error = reserve(&state, refused).unwrap_err();
    assert_eq!(error.code, WireErrorCode::Unsupported);
    assert!(
        state
            .workspace_reservation(&unregistered.intent.operation)
            .unwrap()
            .is_none()
    );
}

#[test]
fn stale_full_service_and_foreign_backend_refuse_without_effects() {
    let (_dir, state) = fixture();
    state.set_provisioning_preflight(Arc::new(Allow));
    let request = request(
        &state,
        project(&state),
        "fenced-workspace",
        "fenced-session",
    );
    let stale = state
        .answer_provisioning(WorkspaceProvisioningCommand::Reserve {
            expected: ServiceId {
                backend: state.service.backend.clone(),
                epoch: state.service.epoch + 1,
            },
            request: Box::new(request.clone()),
        })
        .unwrap_err();
    assert_eq!(stale.code, WireErrorCode::StaleEpoch);
    let foreign = state
        .answer_provisioning(WorkspaceProvisioningCommand::Reserve {
            expected: ServiceId {
                backend: BackendId::parse("other-backend").unwrap(),
                epoch: state.service.epoch,
            },
            request: Box::new(request.clone()),
        })
        .unwrap_err();
    assert_eq!(foreign.code, WireErrorCode::WrongBackend);
    assert!(
        state
            .workspace_reservation(&request.intent.operation)
            .unwrap()
            .is_none()
    );
}

#[test]
fn inspect_survives_a_new_epoch_and_never_invents_records() {
    let (_dir, state) = fixture();
    state.set_provisioning_preflight(Arc::new(Allow));
    let request = request(
        &state,
        project(&state),
        "inspect-workspace",
        "inspect-session",
    );
    let record = reserve(&state, request.clone()).unwrap();
    let new_epoch = ServiceId {
        backend: state.service.backend.clone(),
        epoch: state.service.epoch + 99,
    };
    let found = state
        .answer_provisioning(WorkspaceProvisioningCommand::Inspect {
            expected: new_epoch,
            operation: request.intent.operation.clone(),
        })
        .unwrap()
        .unwrap();
    assert_eq!(found, record);
    let missing = state
        .answer_provisioning(WorkspaceProvisioningCommand::Inspect {
            expected: ServiceId {
                backend: state.service.backend.clone(),
                epoch: state.service.epoch,
            },
            operation: WorkspaceProvisioningId::generate().unwrap(),
        })
        .unwrap();
    assert!(missing.is_none());
}

#[test]
fn daemon_advertises_reserve_feature_once_served() {
    let (_dir, state) = fixture();
    assert!(
        state
            .bootstrap()
            .capabilities
            .features
            .iter()
            .any(|feature| feature == FEATURE_WORKSPACE_PROVISIONING_RESERVE)
    );
    assert!(
        state
            .bootstrap()
            .capabilities
            .features
            .iter()
            .any(|feature| feature
                == morino_wire::workspace::provisioning::FEATURE_WORKSPACE_PROVISIONING_WORKTREE)
    );
}

fn expected_service(state: &DaemonState, epoch: u128) -> WireServiceId {
    WireServiceId {
        backend: WireBackendId::from_api(&state.service.backend),
        epoch,
    }
}

fn answer(
    state: &DaemonState,
    action: WireWorkspaceProvisioningAction,
) -> Result<WireWorkspaceProvisioningReply, String> {
    let request = OperationRequest {
        id: RequestId::new(state.info().backend_id.clone(), state.info().epoch, 1),
        name: OperationName::new(OPERATION_WORKSPACE_PROVISIONING).unwrap(),
        arguments: serde_json::to_value(WireWorkspaceProvisioningRequest {
            schema: WIRE_SCHEMA_VERSION,
            action,
        })
        .unwrap(),
    };
    match crate::ipc::dispatch::answer(state, 1, &request) {
        Outcome::Completed { body } => {
            let reply: WireWorkspaceProvisioningReply = serde_json::from_value(body).unwrap();
            reply.validate().unwrap();
            Ok(reply)
        }
        Outcome::Failed { error } => Err(error.code),
        other => panic!("unexpected wire outcome {other:?}"),
    }
}

#[test]
fn named_dispatch_roundtrips_reserve_and_inspect_without_a_client_namespace() {
    let (_dir, state) = fixture();
    state.set_provisioning_preflight(Arc::new(Allow));
    let api_request = request(&state, project(&state), "wire-workspace", "wire-session");
    let expected = expected_service(&state, state.service.epoch);
    let reply = answer(
        &state,
        WireWorkspaceProvisioningAction::Reserve {
            expected_service: expected.clone(),
            intent: Box::new((&api_request.intent).into()),
            workspace: "wire-workspace".into(),
            session: "wire-session".into(),
        },
    )
    .unwrap();
    assert_eq!(reply.operation, api_request.intent.operation.as_str());
    let wire_record: WireWorkspaceReservationRecord = reply.record.unwrap();
    let record = wire_record.to_api(state.provisioning_client()).unwrap();
    assert_eq!(record.original, api_request);

    let inspect = answer(
        &state,
        WireWorkspaceProvisioningAction::Inspect {
            expected_service: expected_service(&state, state.service.epoch + 5),
            operation: api_request.intent.operation.as_str().to_owned(),
        },
    )
    .unwrap();
    assert_eq!(inspect.record.unwrap(), wire_record);
}

#[test]
fn named_dispatch_refuses_unknown_fields_spoofed_client_and_foreign_backend() {
    let (_dir, state) = fixture();
    state.set_provisioning_preflight(Arc::new(Allow));
    let api_request = request(&state, project(&state), "spoof-workspace", "spoof-session");
    let mut arguments = serde_json::to_value(WireWorkspaceProvisioningRequest {
        schema: WIRE_SCHEMA_VERSION,
        action: WireWorkspaceProvisioningAction::Reserve {
            expected_service: expected_service(&state, state.service.epoch),
            intent: Box::new((&api_request.intent).into()),
            workspace: "spoof-workspace".into(),
            session: "spoof-session".into(),
        },
    })
    .unwrap();
    arguments["action"]["client"] = serde_json::json!("spoofed");
    let request = OperationRequest {
        id: RequestId::new(state.info().backend_id.clone(), state.info().epoch, 1),
        name: OperationName::new(OPERATION_WORKSPACE_PROVISIONING).unwrap(),
        arguments,
    };
    match crate::ipc::dispatch::answer(&state, 1, &request) {
        Outcome::Failed { error } => assert_eq!(error.code, "invalid_input"),
        other => panic!("unexpected outcome {other:?}"),
    }

    let mut foreign = api_request;
    foreign.intent.target.backend = BackendId::parse("other-backend").unwrap();
    let error = answer(
        &state,
        WireWorkspaceProvisioningAction::Reserve {
            expected_service: expected_service(&state, state.service.epoch),
            intent: Box::new((&foreign.intent).into()),
            workspace: "spoof-workspace".into(),
            session: "spoof-session".into(),
        },
    )
    .unwrap_err();
    assert_eq!(error, "invalid_input");
}

#[test]
fn provisioning_client_is_one_stable_backend_local_namespace() {
    let (_dir, state) = fixture();
    assert_eq!(state.provisioning_client(), state.provisioning_client());
    assert_eq!(
        state.provisioning_client(),
        WorkspaceProvisioningClient::parse(PROVISIONING_CLIENT).unwrap()
    );
}

pub(super) fn fixture_git(project: &ProjectId, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(project.as_path())
        .args([
            "-c",
            "user.email=fixture@example.invalid",
            "-c",
            "user.name=Fixture",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
#[test]
fn managed_reservation_pins_the_commit_and_duplicate_reserve_reuses_the_checkout() {
    let (_dir, state) = fixture();
    state.set_provisioning_preflight(Arc::new(Allow));
    let project = project(&state);
    let git = |args: &[&str]| fixture_git(&project, args);
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "base"]);
    let base = git(&["rev-parse", "HEAD"]);
    std::fs::write(project.as_path().join("newer"), "next").unwrap();
    git(&["add", "newer"]);
    git(&["commit", "-qm", "newer"]);
    let mut original = request(&state, project.clone(), "isolated", "session-isolated");
    original.intent.target.worktree_base = Some("HEAD".into());
    assert!(reserve(&state, original.clone()).is_err());
    original.intent.target.worktree_base = Some(base);
    let record = reserve(&state, original.clone()).unwrap();
    let snapshot = state.registry_snapshot().unwrap().to_api().unwrap();
    let definition = snapshot
        .workspaces
        .iter()
        .find(|w| w.id == original.workspace)
        .unwrap();
    assert_eq!(definition.project_id, project);
    let path = definition.checkout.as_ref().unwrap();
    assert!(path.join(".git").is_file());
    assert!(!path.join("newer").exists());
    assert!(project.as_path().join("newer").is_file());
    assert_eq!(reserve(&state, original.clone()).unwrap(), record);
    original.intent.target.worktree_base = Some(git(&["rev-parse", "HEAD"]));
    assert_eq!(
        reserve(&state, original).unwrap_err().code,
        WireErrorCode::Conflict
    );
    assert_eq!(
        git(&["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        2
    );
}
