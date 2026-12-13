use octarium_api::{
    WorkspaceKey,
    workspace::drafts::{
        WorkspaceDraftAgent, WorkspaceDraftId, WorkspaceDraftModel, WorkspaceDraftPayload,
        WorkspaceDraftTarget, WorkspaceProvisioningId,
    },
};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    error::{WireBackendError, WireErrorCode},
};

use super::*;

fn service(epoch: u128) -> ServiceId {
    ServiceId {
        backend: BackendId::parse("settings-import").unwrap(),
        epoch,
    }
}

fn original() -> ExecutionOriginal {
    let workspace = WorkspaceId::parse("reserved-workspace").unwrap();
    let session = SessionId::new("reserved-session");
    let target = WorkspaceDraftTarget {
        worktree_base: None,
        backend: service(7).backend,
        project: octarium_domain::workspace::ProjectId::from_persisted_path(std::path::Path::new(
            "/tmp/project",
        ))
        .unwrap(),
        agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
        settings: WorkspaceDraftSettings {
            model: Some(WorkspaceDraftModel {
                provider: "provider".into(),
                id: "model".into(),
            }),
            thinking: Some("high".into()),
        },
    };
    ExecutionOriginal::new(WorkspaceReservation {
        intent: WorkspaceDraftIntent {
            operation: WorkspaceProvisioningId::generate().unwrap(),
            draft: WorkspaceDraftId::generate().unwrap(),
            source_revision: 4,
            target: target.clone(),
            payload: WorkspaceDraftPayload {
                text: "hello once".into(),
                attachments: vec![],
            },
        },
        workspace: workspace.clone(),
        session: session.clone(),
        state: WorkspaceReservationState::Reserved,
        revision: 5,
        destination: SessionKey {
            workspace: WorkspaceKey {
                backend: target.backend,
                workspace,
            },
            session,
        },
        membership_epoch: 5,
        effective_agent: "pi".into(),
        effective_settings: target.settings,
    })
    .unwrap()
}

fn reply(
    original: &ExecutionOriginal,
    execution: WireWorkspaceExecutionState,
) -> WireWorkspaceExecutionReply {
    WireWorkspaceExecutionReply {
        schema: WIRE_SCHEMA_VERSION,
        operation: original.reservation().intent.operation.as_str().to_owned(),
        record: (!matches!(execution, WireWorkspaceExecutionState::Missing))
            .then(|| original.wire_record()),
        execution,
    }
}

fn accepted(epoch: u128) -> WireWorkspaceExecutionState {
    WireWorkspaceExecutionState::AcceptedInProcess {
        service: (&service(epoch)).into(),
        generation: 2,
        opening_incarnation: 3,
        request_id: "native-prompt-4".into(),
        dispatch_revision: 6,
    }
}

#[test]
fn every_complete_reservation_field_is_correlated_not_only_operation() {
    let original = original();
    for changed in 0..13 {
        let mut response = reply(&original, accepted(7));
        let record = response.record.as_mut().unwrap();
        match changed {
            0 => {
                record.revision += 1;
                record.membership_epoch += 1;
                response.execution = accepted(7);
                if let WireWorkspaceExecutionState::AcceptedInProcess {
                    dispatch_revision, ..
                } = &mut response.execution
                {
                    *dispatch_revision += 1;
                }
            }
            1 => record.original.intent.payload.text.push('!'),
            2 => record.original.intent.source_revision += 1,
            3 => {
                record.original.intent.draft = WorkspaceDraftId::generate().unwrap().as_str().into()
            }
            4 => {
                record.original.workspace = "another-workspace".into();
                record.destination.workspace.workspace = "another-workspace".into();
            }
            5 => {
                record.original.session = "another-session".into();
                record.destination.session = "another-session".into();
            }
            6 => {
                record.original.intent.target.settings.thinking = Some("low".into());
                record.effective_settings.thinking = Some("low".into());
            }
            7 => {
                record
                    .original
                    .intent
                    .target
                    .settings
                    .model
                    .as_mut()
                    .unwrap()
                    .id
                    .push('2');
                record
                    .effective_settings
                    .model
                    .as_mut()
                    .unwrap()
                    .id
                    .push('2');
            }
            8 => {
                record.original.intent.target.agent =
                    octarium_wire::workspace::provisioning::WireWorkspaceDraftAgent::Session {
                        agent: "other".into(),
                    };
                record.effective_agent = "other".into();
            }
            9 => {
                let operation = WorkspaceProvisioningId::generate()
                    .unwrap()
                    .as_str()
                    .to_owned();
                record.original.intent.operation = operation.clone();
                response.operation = operation;
            }
            10 => record.original.intent.payload.attachments.push(
                octarium_wire::workspace::provisioning::WireWorkspaceDraftAttachment::TextFile {
                    name: "extra".into(),
                    text: "text".into(),
                },
            ),
            11 => record.membership_epoch += 1,
            _ => record.destination.session = "unrelated".into(),
        }
        // First eleven cases remain independently valid, but belong to another
        // complete original. The final two exercise malformed correlation too.
        if changed < 11 {
            response.validate().unwrap();
        }
        assert!(
            matches!(
                original.observe_reply(Ok(response), false),
                WorkspaceExecutionOutcome::Unknown(_)
            ),
            "case {changed}"
        );
    }
}

#[test]
fn observation_preserves_phases_without_missing_or_errors_authorizing_replay() {
    let original = original();
    let states = [
        WireWorkspaceExecutionState::Missing,
        WireWorkspaceExecutionState::Reserved,
        WireWorkspaceExecutionState::Pending,
        WireWorkspaceExecutionState::Refused {
            error: WireBackendError::new(WireErrorCode::Unsupported, "unsupported original"),
        },
        WireWorkspaceExecutionState::Unknown {
            error: WireBackendError::new(WireErrorCode::UnknownOutcome, "uncertain original"),
        },
    ];
    for state in states {
        let expected = match state {
            WireWorkspaceExecutionState::Missing => 0,
            WireWorkspaceExecutionState::Reserved => 1,
            WireWorkspaceExecutionState::Pending => 2,
            WireWorkspaceExecutionState::Refused { .. } => 3,
            _ => 4,
        };
        let response = reply(&original, state);
        let outcome = original.observe_reply(Ok(response.clone()), false);
        let actual = match outcome {
            WorkspaceExecutionOutcome::Missing => 0,
            WorkspaceExecutionOutcome::Reserved => 1,
            WorkspaceExecutionOutcome::Pending => 2,
            WorkspaceExecutionOutcome::Refused(error) => {
                assert_eq!(error.code, ErrorCode::Unsupported);
                3
            }
            WorkspaceExecutionOutcome::Unknown(_) => 4,
            other => panic!("unexpected {other:?}"),
        };
        assert_eq!(actual, expected);
        if expected == 0 {
            assert!(matches!(
                original.observe_reply(Ok(response), true),
                WorkspaceExecutionOutcome::Unknown(_)
            ));
        }
    }
    for code in [
        ErrorCode::Busy,
        ErrorCode::NotFound,
        ErrorCode::UnknownOutcome,
        ErrorCode::Denied,
    ] {
        let outcome = original.observe_reply(
            Err(ReceiptError::Operation(BackendError::new(
                code,
                "operation failed",
            ))),
            true,
        );
        assert!(if code == ErrorCode::Busy {
            matches!(outcome, WorkspaceExecutionOutcome::Busy(_))
        } else {
            matches!(outcome, WorkspaceExecutionOutcome::Unknown(_))
        });
    }
    for damaged in 0..8 {
        let mut response = reply(&original, accepted(7));
        match damaged {
            0 => response.schema += 1,
            1 => response.record = None,
            2 => response.execution = WireWorkspaceExecutionState::Missing,
            _ => {
                let WireWorkspaceExecutionState::AcceptedInProcess {
                    generation,
                    opening_incarnation,
                    request_id,
                    dispatch_revision,
                    service,
                } = &mut response.execution
                else {
                    unreachable!()
                };
                match damaged {
                    3 => *generation = 0,
                    4 => *opening_incarnation = 0,
                    5 => request_id.push('\n'),
                    6 => *dispatch_revision = 5,
                    _ => service.backend.value = "foreign".into(),
                }
            }
        }
        assert!(
            matches!(
                original.observe_reply(Ok(response), false),
                WorkspaceExecutionOutcome::Unknown(_)
            ),
            "damaged {damaged}"
        );
    }
}
