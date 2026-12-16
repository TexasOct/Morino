//! Prepared Reserve is consuming; Inspect is durable correlation without replay.
use std::sync::{Arc, Mutex};

use octarium_api::{
    BackendId, ErrorCode, ServiceId, SessionKey,
    workspace::{
        drafts::{
            WorkspaceDraftAgent, WorkspaceDraftId, WorkspaceDraftIntent, WorkspaceDraftModel,
            WorkspaceDraftPayload, WorkspaceDraftSettings, WorkspaceDraftTarget,
            WorkspaceProvisioningId,
        },
        provisioning::{
            WorkspaceProvisioningClient, WorkspaceReservationRecord, WorkspaceReservationRequest,
            WorkspaceReservationState,
        },
    },
};
use octarium_domain::{
    SessionId,
    workspace::{ProjectId, WorkspaceId},
};
use octarium_protocol::{OperationRequest, Outcome};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    workspace::provisioning::{
        OPERATION_WORKSPACE_PROVISIONING, WireWorkspaceProvisioningReply,
        WireWorkspaceReservationRecord,
    },
};

use super::*;
use crate::ipc::fixtures::ScriptedControl;

fn peer(
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    peer_at(expected(), operations)
}

fn peer_at(
    service: ServiceId,
    operations: impl Fn(&OperationRequest) -> Option<Outcome> + Send + 'static,
) -> ScriptedControl {
    let artifact = octarium_wire::registry::WireClientImport {
        schema: WIRE_SCHEMA_VERSION,
        backend: octarium_wire::ids::WireBackendId {
            value: "settings-import".into(),
        },
        format: octarium_wire::registry::CLIENT_IMPORT_FORMAT.into(),
        bytes: vec![],
    };
    ScriptedControl::with_registry_at(artifact, (&service).into(), operations)
}

fn expected() -> ServiceId {
    ServiceId {
        backend: BackendId::parse("settings-import").unwrap(),
        epoch: 7,
    }
}

fn intent() -> WorkspaceDraftIntent {
    WorkspaceDraftIntent {
        operation: WorkspaceProvisioningId::generate().unwrap(),
        draft: WorkspaceDraftId::generate().unwrap(),
        source_revision: 4,
        target: WorkspaceDraftTarget {
            worktree_base: None,
            backend: BackendId::parse("settings-import").unwrap(),
            project: ProjectId::from_persisted_path(std::path::Path::new("/tmp/project")).unwrap(),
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
            attachments: vec![],
        },
    }
}

fn record(original: &WorkspaceReservationRequest) -> WireWorkspaceReservationRecord {
    let record = WorkspaceReservationRecord {
        original: original.clone(),
        state: WorkspaceReservationState::Reserved,
        revision: 5,
        destination: SessionKey {
            workspace: octarium_api::WorkspaceKey {
                backend: original.intent.target.backend.clone(),
                workspace: original.workspace.clone(),
            },
            session: original.session.clone(),
        },
        membership_epoch: 5,
        effective_agent: "agent".into(),
        effective_settings: original.intent.target.settings.clone(),
    };
    record.validate().unwrap();
    WireWorkspaceReservationRecord::from(&record)
}

fn reply(original: &WorkspaceReservationRequest) -> WireWorkspaceProvisioningReply {
    WireWorkspaceProvisioningReply {
        schema: WIRE_SCHEMA_VERSION,
        operation: original.intent.operation.as_str().to_owned(),
        record: Some(record(original)),
    }
}

fn original(intent: WorkspaceDraftIntent) -> WorkspaceReservationOriginal {
    WorkspaceReservationOriginal::new(
        intent,
        WorkspaceId::parse("reserved-workspace").unwrap(),
        SessionId::new("reserved-session"),
    )
    .unwrap()
}

#[test]
fn prepared_reserve_is_not_sent_until_execute_and_has_no_client_namespace() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = calls.clone();
    let peer = peer(move |request| {
        if request.name.as_str() != OPERATION_WORKSPACE_PROVISIONING {
            return None;
        }
        let arguments = request.arguments.clone();
        let request: octarium_wire::workspace::provisioning::WireWorkspaceProvisioningRequest =
            serde_json::from_value(arguments.clone()).unwrap();
        let octarium_wire::workspace::provisioning::WorkspaceProvisioningCommand::Reserve {
            request: api_request,
            ..
        } = request
            .to_command(WorkspaceProvisioningClient::parse("settings-import").unwrap())
            .unwrap()
        else {
            panic!("reserve")
        };
        captured.lock().unwrap().push(arguments);
        Some(Outcome::Completed {
            body: serde_json::to_value(reply(&api_request)).unwrap(),
        })
    });
    let intent = intent();
    let expected = expected();
    let mut isolated = intent.clone();
    isolated.target.worktree_base = Some("a".repeat(40));
    assert!(matches!(
        peer.control.prepare_workspace_reservation(
            &expected,
            isolated,
            WorkspaceId::new(),
            SessionId::new_provisional()
        ),
        Err(RemoteError::Unsupported(_))
    ));
    let prepared = peer
        .control
        .prepare_workspace_reservation(
            &expected,
            intent.clone(),
            WorkspaceId::parse("reserved-workspace").unwrap(),
            SessionId::new("reserved-session"),
        )
        .unwrap();
    assert!(calls.lock().unwrap().is_empty(), "prepare must not send");
    assert_eq!(prepared.original().intent(), &intent);
    assert_eq!(prepared.id().epoch.0, 7);

    let WorkspaceProvisioningOutcome::Reserved(record) = prepared.execute() else {
        panic!("expected durable reservation");
    };
    assert_eq!(record.intent, intent);
    assert_eq!(record.workspace.as_str(), "reserved-workspace");
    assert_eq!(record.session.0, "reserved-session");
    assert_eq!(record.destination.session, record.session);
    assert_eq!(record.membership_epoch, record.revision);
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert!(calls[0]["action"].get("client").is_none());
    assert_eq!(calls[0]["action"]["kind"], "reserve");
}

#[test]
fn stale_or_foreign_expected_service_is_refused_before_send() {
    let peer = peer(|request| {
        assert_ne!(
            request.name.as_str(),
            OPERATION_WORKSPACE_PROVISIONING,
            "refused prepare must not send"
        );
        None
    });
    let stale = match peer.control.prepare_workspace_reservation(
        &ServiceId {
            backend: BackendId::parse("settings-import").unwrap(),
            epoch: 8,
        },
        intent(),
        WorkspaceId::parse("reserved-workspace").unwrap(),
        SessionId::new("reserved-session"),
    ) {
        Err(error) => error,
        Ok(_) => panic!("stale authority"),
    };
    assert!(matches!(stale, RemoteError::Closed(_)));

    let foreign = match peer.control.prepare_workspace_reservation(
        &ServiceId {
            backend: BackendId::parse("other-backend").unwrap(),
            epoch: 7,
        },
        intent(),
        WorkspaceId::parse("reserved-workspace").unwrap(),
        SessionId::new("reserved-session"),
    ) {
        Err(error) => error,
        Ok(_) => panic!("foreign backend"),
    };
    assert!(matches!(foreign, RemoteError::Closed(_)));
}

#[test]
fn inspect_uses_the_original_operation_at_a_new_epoch_and_never_reserves() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let captured = calls.clone();
    let intent = intent();
    let captured_intent = intent.clone();
    let service = ServiceId {
        epoch: 99,
        ..expected()
    };
    let peer = peer_at(service.clone(), move |request| {
        if request.name.as_str() != OPERATION_WORKSPACE_PROVISIONING {
            return None;
        }
        captured.lock().unwrap().push(request.arguments.clone());
        let request: octarium_wire::workspace::provisioning::WireWorkspaceProvisioningRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        let octarium_wire::workspace::provisioning::WorkspaceProvisioningCommand::Inspect {
            operation,
            ..
        } = request
            .to_command(WorkspaceProvisioningClient::parse("settings-import").unwrap())
            .unwrap()
        else {
            panic!("inspect")
        };
        let mut intent = captured_intent.clone();
        intent.operation = operation;
        let api_request = octarium_api::workspace::provisioning::WorkspaceReservationRequest {
            client: WorkspaceProvisioningClient::parse("settings-import").unwrap(),
            intent,
            workspace: WorkspaceId::parse("reserved-workspace").unwrap(),
            session: SessionId::new("reserved-session"),
        };
        Some(Outcome::Completed {
            body: serde_json::to_value(reply(&api_request)).unwrap(),
        })
    });
    let original = original(intent);
    assert!(matches!(
        original.inspect(&peer.control, &expected()),
        WorkspaceProvisioningOutcome::Unknown(_)
    ));
    assert!(calls.lock().unwrap().is_empty());
    let outcome = original.inspect(&peer.control, &service);
    let WorkspaceProvisioningOutcome::Reserved(record) = outcome else {
        panic!("expected durable reservation");
    };
    assert_eq!(record.workspace.as_str(), "reserved-workspace");
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["action"]["kind"], "inspect");
    assert_eq!(calls[0]["action"]["expected_service"]["epoch"], "99");
    assert!(calls[0]["action"].get("session").is_none());
}

#[test]
fn missing_inspect_receipt_and_execute_without_receipt_are_not_success() {
    let original = original(intent());
    let peer = peer(move |request| {
        if request.name.as_str() != OPERATION_WORKSPACE_PROVISIONING {
            return None;
        }
        let request: octarium_wire::workspace::provisioning::WireWorkspaceProvisioningRequest =
            serde_json::from_value(request.arguments.clone()).unwrap();
        let operation = match request.action {
            octarium_wire::workspace::provisioning::WireWorkspaceProvisioningAction::Inspect {
                operation,
                ..
            } => operation,
            _ => panic!("inspect"),
        };
        Some(Outcome::Completed {
            body: serde_json::to_value(WireWorkspaceProvisioningReply {
                schema: WIRE_SCHEMA_VERSION,
                operation,
                record: None,
            })
            .unwrap(),
        })
    });
    assert!(matches!(
        original.inspect(
            &peer.control,
            &ServiceId {
                backend: BackendId::parse("settings-import").unwrap(),
                epoch: 7,
            },
        ),
        WorkspaceProvisioningOutcome::Missing
    ));
}

#[test]
fn inspect_accepts_durable_long_and_whitespace_sessions_without_reserving() {
    for session in [
        "s".repeat(129),
        "é".repeat(256),
        " leading inner trailing ".into(),
    ] {
        let original = WorkspaceReservationOriginal::new(
            intent(),
            WorkspaceId::parse("reserved-workspace").unwrap(),
            SessionId::new(session),
        )
        .unwrap();
        let request = WorkspaceReservationRequest {
            client: WorkspaceProvisioningClient::parse("octarium-daemon").unwrap(),
            intent: original.intent().clone(),
            workspace: original.workspace().clone(),
            session: original.session().clone(),
        };
        let calls = Arc::new(Mutex::new(0));
        let observed = calls.clone();
        let peer = peer(move |operation| {
            if operation.name.as_str() != OPERATION_WORKSPACE_PROVISIONING {
                return None;
            }
            assert_eq!(operation.arguments["action"]["kind"], "inspect");
            *observed.lock().unwrap() += 1;
            Some(Outcome::Completed {
                body: serde_json::to_value(reply(&request)).unwrap(),
            })
        });
        let WorkspaceProvisioningOutcome::Reserved(record) =
            original.inspect(&peer.control, &expected())
        else {
            panic!("valid durable session must be inspectable");
        };
        assert_eq!(record.session, *original.session());
        assert_eq!(*calls.lock().unwrap(), 1);
    }
}

#[test]
fn matching_invalid_agent_receipt_stays_unknown_without_an_execution_attempt() {
    let original = original(intent());
    let request = WorkspaceReservationRequest {
        client: WorkspaceProvisioningClient::parse("octarium-daemon").unwrap(),
        intent: original.intent().clone(),
        workspace: original.workspace().clone(),
        session: original.session().clone(),
    };
    let mut response = reply(&request);
    let record = response.record.as_mut().unwrap();
    record.original.intent.target.agent =
        octarium_wire::workspace::provisioning::WireWorkspaceDraftAgent::Session {
            agent: "agent/name".into(),
        };
    record.effective_agent = "agent/name".into();
    assert!(matches!(
        original.observe_reply(Ok(response), false),
        WorkspaceProvisioningOutcome::Unknown(_)
    ));
}

#[test]
fn execute_without_a_retained_receipt_is_unknown_not_retried() {
    let calls = Arc::new(Mutex::new(0));
    let captured = calls.clone();
    let intent = intent();
    let operation = intent.operation.as_str().to_owned();
    let peer = peer(move |request| {
        if request.name.as_str() != OPERATION_WORKSPACE_PROVISIONING {
            return None;
        }
        *captured.lock().unwrap() += 1;
        Some(Outcome::Completed {
            body: serde_json::to_value(WireWorkspaceProvisioningReply {
                schema: WIRE_SCHEMA_VERSION,
                operation: operation.clone(),
                record: None,
            })
            .unwrap(),
        })
    });
    let prepared = peer
        .control
        .prepare_workspace_reservation(
            &expected(),
            intent,
            WorkspaceId::parse("reserved-workspace").unwrap(),
            SessionId::new("reserved-session"),
        )
        .unwrap();
    assert!(matches!(
        prepared.execute(),
        WorkspaceProvisioningOutcome::Unknown(_)
    ));
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn invalid_original_is_refused_before_prepare_allocates_a_request_id() {
    let peer = peer(|request| {
        assert_ne!(
            request.name.as_str(),
            OPERATION_WORKSPACE_PROVISIONING,
            "invalid original must not send"
        );
        None
    });
    let mut bad = intent();
    bad.payload.text.clear();
    let result = peer.control.prepare_workspace_reservation(
        &expected(),
        bad,
        WorkspaceId::parse("reserved-workspace").unwrap(),
        SessionId::new("reserved-session"),
    );
    match result {
        Err(RemoteError::Operation(error)) => assert_eq!(error.code, ErrorCode::InvalidInput),
        Ok(_) => panic!("empty payload"),
        Err(error) => panic!("unexpected {error}"),
    }
}

#[test]
fn foreign_target_backend_is_refused_without_send() {
    let peer = peer(|request| {
        assert_ne!(
            request.name.as_str(),
            OPERATION_WORKSPACE_PROVISIONING,
            "foreign target must not send"
        );
        None
    });
    let mut intent = intent();
    intent.target.backend = BackendId::parse("other-backend").unwrap();
    let result = peer.control.prepare_workspace_reservation(
        &expected(),
        intent,
        WorkspaceId::parse("reserved-workspace").unwrap(),
        SessionId::new("reserved-session"),
    );
    assert!(matches!(result, Err(RemoteError::Closed(_))));
}
