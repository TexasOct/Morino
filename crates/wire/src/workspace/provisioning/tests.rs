use octarium_api::{
    BackendId, SessionKey, WorkspaceKey,
    workspace::{
        drafts,
        provisioning::{
            self, WorkspaceReservationRecord, WorkspaceReservationRequest,
            WorkspaceReservationState,
        },
    },
};
use octarium_domain::{
    SessionId,
    workspace::{ProjectId, WorkspaceId},
};
use serde_json::json;

use super::*;
use crate::{WIRE_SCHEMA_VERSION, error::WireErrorCode, ids::WireBackendId};

fn identity(byte: char) -> String {
    byte.to_string().repeat(48)
}

pub(super) fn service(epoch: u128) -> WireServiceId {
    WireServiceId {
        backend: WireBackendId {
            value: "backend".into(),
        },
        epoch,
    }
}

fn intent() -> WireWorkspaceDraftIntent {
    WireWorkspaceDraftIntent {
        operation: identity('a'),
        draft: identity('b'),
        source_revision: 9,
        target: WireWorkspaceDraftTarget {
            worktree_base: None,
            backend: "backend".into(),
            project: "/tmp/project".into(),
            agent: WireWorkspaceDraftAgent::Session {
                agent: "agent".into(),
            },
            settings: WireWorkspaceDraftSettings {
                model: Some(WireWorkspaceDraftModel {
                    provider: "provider".into(),
                    id: "model".into(),
                }),
                thinking: Some("high".into()),
                options: Vec::new(),
            },
        },
        payload: WireWorkspaceDraftPayload {
            text: "hello".into(),
            attachments: vec![
                WireWorkspaceDraftAttachment::TextFile {
                    name: "first.txt".into(),
                    text: "one".into(),
                },
                WireWorkspaceDraftAttachment::Image {
                    mime_type: "image/png".into(),
                    data: "AAAA".into(),
                    display_name: None,
                },
                WireWorkspaceDraftAttachment::TextFile {
                    name: "first.txt".into(),
                    text: "one".into(),
                },
            ],
        },
    }
}

fn request() -> WireWorkspaceProvisioningRequest {
    WireWorkspaceProvisioningRequest {
        schema: WIRE_SCHEMA_VERSION,
        action: WireWorkspaceProvisioningAction::Reserve {
            expected_service: service(1),
            intent: Box::new(intent()),
            workspace: "new-workspace".into(),
            session: "session".into(),
        },
    }
}

pub(super) fn record() -> WireWorkspaceReservationRecord {
    let request = request();
    let WireWorkspaceProvisioningAction::Reserve {
        intent,
        workspace,
        session,
        ..
    } = &request.action
    else {
        panic!("reserve")
    };
    let original = WorkspaceReservationRequest {
        client: octarium_api::workspace::provisioning::WorkspaceProvisioningClient::parse(
            "octarium-daemon",
        )
        .unwrap(),
        intent: intent.to_api().unwrap(),
        workspace: WorkspaceId::parse(workspace).unwrap(),
        session: SessionId::new(session),
    };
    let record = WorkspaceReservationRecord {
        state: WorkspaceReservationState::Reserved,
        revision: 3,
        destination: SessionKey {
            workspace: WorkspaceKey {
                backend: BackendId::parse("backend").unwrap(),
                workspace: WorkspaceId::parse("new-workspace").unwrap(),
            },
            session: SessionId::new("session"),
        },
        membership_epoch: 3,
        effective_agent: "agent".into(),
        effective_settings: drafts::WorkspaceDraftSettings {
            model: Some(drafts::WorkspaceDraftModel {
                provider: "provider".into(),
                id: "model".into(),
            }),
            thinking: Some("high".into()),
            options: Vec::new(),
        },
        original,
    };
    record.validate().unwrap();
    WireWorkspaceReservationRecord::from(&record)
}

#[test]
fn reserve_roundtrips_exact_payload_order_duplicates_and_optional_settings() {
    let request = request();
    request.validate().unwrap();
    let encoded = serde_json::to_value(&request).unwrap();
    let decoded: WireWorkspaceProvisioningRequest =
        serde_json::from_value(encoded.clone()).unwrap();
    assert_eq!(decoded, request);

    let api_request = match decoded
        .to_command(provisioning::WorkspaceProvisioningClient::parse("daemon").unwrap())
        .unwrap()
    {
        WorkspaceProvisioningCommand::Reserve { expected, request } => {
            assert_eq!(expected.backend.as_str(), "backend");
            assert_eq!(expected.epoch, 1);
            request
        }
        other => panic!("unexpected command {other:?}"),
    };
    assert_eq!(
        api_request.intent.payload.attachments.len(),
        3,
        "duplicate occurrences survive"
    );
    assert!(api_request.intent.payload.attachments[0] == api_request.intent.payload.attachments[2]);
    assert_eq!(
        api_request.intent.target.settings.thinking.as_deref(),
        Some("high")
    );
    assert_eq!(
        api_request
            .intent
            .target
            .settings
            .model
            .as_ref()
            .unwrap()
            .id,
        "model"
    );
}

#[test]
fn none_settings_are_explicit_and_roundtrip() {
    let mut request = request();
    let WireWorkspaceProvisioningAction::Reserve { intent, .. } = &mut request.action else {
        panic!("reserve")
    };
    intent.target.settings = WireWorkspaceDraftSettings {
        model: None,
        thinking: None,
        options: Vec::new(),
    };
    request.validate().unwrap();
    let encoded = serde_json::to_value(&request).unwrap();
    assert_eq!(
        encoded["action"]["intent"]["target"]["settings"],
        json!({"model": null, "thinking": null})
    );
    let decoded: WireWorkspaceProvisioningRequest = serde_json::from_value(encoded).unwrap();
    assert_eq!(decoded, request);
}

#[test]
fn inspect_roundtrips_without_a_client_namespace() {
    let request = WireWorkspaceProvisioningRequest {
        schema: WIRE_SCHEMA_VERSION,
        action: WireWorkspaceProvisioningAction::Inspect {
            expected_service: service(99),
            operation: identity('a'),
        },
    };
    request.validate().unwrap();
    let encoded = serde_json::to_value(&request).unwrap();
    assert!(encoded["action"].get("client").is_none());
    let decoded: WireWorkspaceProvisioningRequest = serde_json::from_value(encoded).unwrap();
    match decoded.to_command(provisioning::WorkspaceProvisioningClient::parse("daemon").unwrap()) {
        Ok(WorkspaceProvisioningCommand::Inspect {
            expected,
            operation,
        }) => {
            assert_eq!(expected.epoch, 99);
            assert_eq!(operation.as_str(), identity('a'));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn spoofed_client_namespace_is_an_unknown_field() {
    let mut encoded = serde_json::to_value(request()).unwrap();
    encoded["action"]["client"] = json!("spoofed");
    assert!(serde_json::from_value::<WireWorkspaceProvisioningRequest>(encoded).is_err());
}

#[test]
fn invalid_identities_and_schema_are_refused() {
    let mut bad = request();
    bad.schema = 14;
    assert_eq!(bad.validate().unwrap_err().code, WireErrorCode::Unsupported);

    let mut bad = request();
    let WireWorkspaceProvisioningAction::Reserve { intent, .. } = &mut bad.action else {
        panic!("reserve")
    };
    intent.operation = "not-an-operation".into();
    assert_eq!(
        bad.validate().unwrap_err().code,
        WireErrorCode::InvalidInput
    );

    let mut bad = request();
    let WireWorkspaceProvisioningAction::Reserve { intent, .. } = &mut bad.action else {
        panic!("reserve")
    };
    intent.target.project = "relative/project".into();
    assert_eq!(
        bad.validate().unwrap_err().code,
        WireErrorCode::InvalidInput
    );

    let mut bad = request();
    let WireWorkspaceProvisioningAction::Reserve { workspace, .. } = &mut bad.action else {
        panic!("reserve")
    };
    *workspace = "has space".into();
    assert_eq!(
        bad.validate().unwrap_err().code,
        WireErrorCode::InvalidInput
    );

    let mut bad = request();
    let WireWorkspaceProvisioningAction::Reserve { session, .. } = &mut bad.action else {
        panic!("reserve")
    };
    *session = "has\ncontrol".into();
    assert_eq!(
        bad.validate().unwrap_err().code,
        WireErrorCode::InvalidInput
    );

    let mut bad = request();
    let WireWorkspaceProvisioningAction::Reserve {
        expected_service, ..
    } = &mut bad.action
    else {
        panic!("reserve")
    };
    expected_service.epoch = 0;
    assert_eq!(
        bad.validate().unwrap_err().code,
        WireErrorCode::InvalidInput
    );

    let mut bad = request();
    let WireWorkspaceProvisioningAction::Reserve { intent, .. } = &mut bad.action else {
        panic!("reserve")
    };
    intent.source_revision = 0;
    assert_eq!(
        bad.validate().unwrap_err().code,
        WireErrorCode::InvalidInput
    );
}

#[test]
fn durable_session_boundaries_are_symmetric_for_reserve_and_receipts() {
    let client = provisioning::WorkspaceProvisioningClient::parse("daemon").unwrap();
    for (session, valid) in [
        ("s".repeat(128), true),
        ("s".repeat(129), true),
        ("é".repeat(256), true),
        (" leading inner trailing ".into(), true),
        (" ".into(), true),
        (String::new(), false),
        ("s".repeat(513), false),
        ("é".repeat(257), false),
        ("line\nbreak".into(), false),
        ("nul\0byte".into(), false),
    ] {
        let mut request = request();
        let WireWorkspaceProvisioningAction::Reserve { session: value, .. } = &mut request.action
        else {
            panic!("reserve")
        };
        *value = session.clone();
        assert_eq!(request.validate().is_ok(), valid, "request {session:?}");
        assert_eq!(request.to_command(client.clone()).is_ok(), valid);
        let mut record = record();
        record.original.session = session.clone();
        record.destination.session = session;
        assert_eq!(record.validate().is_ok(), valid);
        assert_eq!(record.to_api(client.clone()).is_ok(), valid);
        assert_eq!(record.original.to_api(client.clone()).is_ok(), valid);
    }
}

#[test]
fn matching_store_invalid_agent_labels_are_not_valid_reservation_receipts() {
    let client = provisioning::WorkspaceProvisioningClient::parse("daemon").unwrap();
    for (agent, valid) in [
        ("a".repeat(128), true),
        ("A-z_0.9".into(), true),
        ("a".repeat(129), false),
        ("a b".into(), false),
        ("é".into(), false),
        ("agent/name".into(), false),
    ] {
        let mut request = request();
        let WireWorkspaceProvisioningAction::Reserve { intent, .. } = &mut request.action else {
            panic!("reserve")
        };
        intent.target.agent = WireWorkspaceDraftAgent::Session {
            agent: agent.clone(),
        };
        assert_eq!(request.validate().is_ok(), valid);
        let mut record = record();
        record.original.intent.target.agent = WireWorkspaceDraftAgent::Session {
            agent: agent.clone(),
        };
        record.effective_agent = agent;
        assert_eq!(record.validate().is_ok(), valid);
        assert_eq!(record.to_api(client.clone()).is_ok(), valid);
        assert_eq!(record.original.to_api(client.clone()).is_ok(), valid);
    }
}

#[test]
fn foreign_target_backend_is_refused() {
    let mut bad = request();
    let WireWorkspaceProvisioningAction::Reserve { intent, .. } = &mut bad.action else {
        panic!("reserve")
    };
    intent.target.backend = "other-backend".into();
    assert_eq!(
        bad.validate().unwrap_err().code,
        WireErrorCode::InvalidInput
    );
}

#[test]
fn unknown_nested_fields_are_refused() {
    let mut encoded = serde_json::to_value(request()).unwrap();
    encoded["action"]["intent"]["target"]["settings"]["temperature"] = json!(1);
    assert!(serde_json::from_value::<WireWorkspaceProvisioningRequest>(encoded).is_err());
}

#[test]
fn reply_correlates_operation_destination_and_settings() {
    let reply = WireWorkspaceProvisioningReply {
        schema: WIRE_SCHEMA_VERSION,
        operation: identity('a'),
        record: Some(record()),
    };
    reply.validate().unwrap();

    let mut bad = reply.clone();
    bad.operation = identity('b');
    assert_eq!(
        bad.validate().unwrap_err().code,
        WireErrorCode::InvalidInput
    );

    let mut bad = reply.clone();
    bad.record.as_mut().unwrap().destination.workspace.workspace = "other".into();
    assert_eq!(
        bad.validate().unwrap_err().code,
        WireErrorCode::InvalidInput
    );

    let mut bad = reply;
    bad.record.as_mut().unwrap().effective_settings.thinking = Some("low".into());
    assert_eq!(
        bad.validate().unwrap_err().code,
        WireErrorCode::InvalidInput
    );
}

#[test]
fn invalid_original_is_rejected_before_a_malformed_destination() {
    let mut wire = record();
    let client = provisioning::WorkspaceProvisioningClient::parse("octarium-daemon").unwrap();
    wire.original.intent.source_revision = 0;
    let expected = wire.original.to_api(client.clone()).unwrap_err();
    assert_eq!(wire.to_api(client.clone()).unwrap_err(), expected);
    wire.destination.workspace.workspace.clear();
    assert_eq!(wire.to_api(client).unwrap_err(), expected);
}

#[test]
fn record_conversion_uses_the_daemon_client_and_preserves_correlation() {
    let wire = record();
    let daemon = provisioning::WorkspaceProvisioningClient::parse("octarium-daemon").unwrap();
    let record = wire.to_api(daemon).unwrap();
    assert_eq!(record.original.intent.operation.as_str(), identity('a'));
    assert_eq!(record.destination.session.0, "session");
    assert_eq!(record.membership_epoch, record.revision);
    let rebuilt = WireWorkspaceReservationRecord::from(&record);
    assert_eq!(rebuilt, wire);
    assert_eq!(
        record.original.intent.target.project,
        ProjectId::from_persisted_path(std::path::Path::new("/tmp/project")).unwrap()
    );
}

#[test]
fn reservation_accepts_only_full_worktree_commits_and_omits_default_checkout() {
    assert!(
        serde_json::to_value(intent()).unwrap()["target"]
            .get("worktree_base")
            .is_none()
    );
    for (base, allowed) in [
        ("HEAD".to_owned(), false),
        ("/tmp/path".to_owned(), false),
        ("z".repeat(40), false),
        ("a".repeat(40), true),
        ("0".repeat(64), true),
    ] {
        let mut value = request();
        let WireWorkspaceProvisioningAction::Reserve { intent, .. } = &mut value.action else {
            unreachable!()
        };
        intent.target.worktree_base = Some(base);
        assert_eq!(value.validate().is_ok(), allowed);
    }
}
