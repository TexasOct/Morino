use octarium_domain::workspace::ProjectId;

use super::*;
use crate::{
    identity::{BackendId, WorkspaceKey},
    workspace::drafts::{
        WorkspaceDraftAgent, WorkspaceDraftAttachment, WorkspaceDraftId, WorkspaceDraftIntent,
        WorkspaceDraftModel, WorkspaceDraftPayload, WorkspaceDraftProvisioningOriginal,
        WorkspaceDraftSettings, WorkspaceDraftTarget, WorkspaceProvisioningId,
    },
};

fn request() -> WorkspaceReservationRequest {
    WorkspaceReservationRequest {
        client: WorkspaceProvisioningClient::parse("trusted-client").unwrap(),
        workspace: WorkspaceId::parse("reserved-workspace").unwrap(),
        session: SessionId::new("reserved-session"),
        intent: WorkspaceDraftIntent {
            operation: WorkspaceProvisioningId::generate().unwrap(),
            draft: WorkspaceDraftId::generate().unwrap(),
            source_revision: 1,
            target: WorkspaceDraftTarget {
                worktree_base: None,
                backend: BackendId::parse("backend").unwrap(),
                project: ProjectId::from_persisted_path(std::path::Path::new("/tmp/project"))
                    .unwrap(),
                agent: WorkspaceDraftAgent::Session { agent: "pi".into() },
                settings: WorkspaceDraftSettings::default(),
            },
            payload: WorkspaceDraftPayload {
                text: "original".into(),
                attachments: vec![],
            },
        },
    }
}

fn record(original: WorkspaceReservationRequest) -> WorkspaceReservationRecord {
    let WorkspaceDraftAgent::Session { agent } = &original.intent.target.agent else {
        panic!("session")
    };
    WorkspaceReservationRecord {
        revision: 1,
        membership_epoch: 1,
        state: WorkspaceReservationState::Reserved,
        destination: SessionKey {
            workspace: WorkspaceKey {
                backend: original.intent.target.backend.clone(),
                workspace: original.workspace.clone(),
            },
            session: original.session.clone(),
        },
        effective_agent: agent.clone(),
        effective_settings: original.intent.target.settings.clone(),
        original,
    }
}

#[test]
fn client_local_proposal_validation_matches_reservation_without_inventing_a_client() {
    for session in [" original session ".into(), "é".repeat(256)] {
        let mut reservation = request();
        reservation.session = SessionId::new(session);
        reservation.validate().unwrap();
        WorkspaceDraftProvisioningOriginal {
            intent: reservation.intent,
            workspace: reservation.workspace,
            session: reservation.session,
        }
        .validate()
        .unwrap();
    }
    for case in 0..5 {
        let mut reservation = request();
        match case {
            0 => reservation.session = SessionId::new("s".repeat(513)),
            1 => reservation.session = SessionId::new("bad\nidentity"),
            2 => reservation.intent.source_revision = 0,
            3 => reservation.intent.payload = WorkspaceDraftPayload::default(),
            _ => {
                reservation.intent.target.agent = WorkspaceDraftAgent::Session {
                    agent: "bad/agent".into(),
                }
            }
        }
        assert_eq!(
            reservation.validate().unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            WorkspaceDraftProvisioningOriginal {
                intent: reservation.intent,
                workspace: reservation.workspace,
                session: reservation.session,
            }
            .validate()
            .unwrap_err()
            .code,
            ErrorCode::InvalidInput
        );
    }
}

#[test]
fn borrowed_input_validation_matches_durable_original_without_inventing_a_revision() {
    for case in [
        "valid",
        "whitespace session",
        "utf8 session boundary",
        "empty session",
        "control session",
        "oversized session",
        "agent boundary",
        "oversized agent",
        "invalid agent",
        "empty payload",
        "whitespace payload",
        "empty model",
        "control thinking",
        "duplicate files",
        "empty filename",
        "empty image",
        "attachment boundary",
        "too many attachments",
        "payload boundary",
        "oversized payload",
    ] {
        let mut reservation = request();
        match case {
            "whitespace session" => reservation.session = SessionId::new(" original session "),
            "utf8 session boundary" => reservation.session = SessionId::new("é".repeat(256)),
            "empty session" => reservation.session = SessionId::new(""),
            "control session" => reservation.session = SessionId::new("original\nidentity"),
            "oversized session" => reservation.session = SessionId::new("s".repeat(513)),
            "agent boundary" | "oversized agent" | "invalid agent" => {
                reservation.intent.target.agent = WorkspaceDraftAgent::Session {
                    agent: match case {
                        "agent boundary" => "a".repeat(128),
                        "oversized agent" => "a".repeat(129),
                        _ => "bad/agent".into(),
                    },
                };
            }
            "empty payload" => reservation.intent.payload = WorkspaceDraftPayload::default(),
            "whitespace payload" => reservation.intent.payload.text = " \n\t".into(),
            "empty model" => {
                reservation.intent.target.settings.model = Some(WorkspaceDraftModel {
                    provider: "provider".into(),
                    id: String::new(),
                })
            }
            "control thinking" => {
                reservation.intent.target.settings.thinking = Some("high\n".into())
            }
            "duplicate files"
            | "empty filename"
            | "attachment boundary"
            | "too many attachments" => {
                reservation.intent.payload.attachments = vec![
                    WorkspaceDraftAttachment::TextFile {
                        name: if case == "empty filename" {
                            String::new()
                        } else {
                            "duplicate.txt".into()
                        },
                        text: "original file".into(),
                    };
                    match case {
                        "attachment boundary" => 256,
                        "too many attachments" => 257,
                        _ => 2,
                    }
                ];
            }
            "empty image" => {
                reservation.intent.payload.attachments = vec![WorkspaceDraftAttachment::Image {
                    mime_type: "image/png".into(),
                    data: String::new(),
                    display_name: None,
                }]
            }
            "payload boundary" => reservation.intent.payload.text = "x".repeat(4 * 1024 * 1024),
            "oversized payload" => {
                reservation.intent.payload.text = "x".repeat(4 * 1024 * 1024 + 1)
            }
            "valid" => {}
            _ => unreachable!(),
        }
        let borrowed = WorkspaceDraftProvisioningOriginal::validate_input(
            &reservation.intent.target,
            &reservation.intent.payload,
            &reservation.session,
        )
        .map_err(|error| (error.code, error.detail));
        let owned = WorkspaceDraftProvisioningOriginal {
            intent: reservation.intent.clone(),
            workspace: reservation.workspace.clone(),
            session: reservation.session.clone(),
        }
        .validate()
        .map_err(|error| (error.code, error.detail));
        assert_eq!(borrowed, owned, "{case}");
        assert_eq!(
            borrowed,
            reservation
                .validate()
                .map_err(|error| (error.code, error.detail)),
            "{case}"
        );
    }
    // Pre-save validation has no revision to authenticate. Only validation of
    // the retained durable original can require a confirmed nonzero revision.
    let mut unsaved = request();
    unsaved.intent.source_revision = 0;
    WorkspaceDraftProvisioningOriginal::validate_input(
        &unsaved.intent.target,
        &unsaved.intent.payload,
        &unsaved.session,
    )
    .unwrap();
    assert_eq!(
        unsaved.validate().unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn dispatch_marker_is_correlated_but_not_execution_authority() {
    let record = record(request());
    let marker = WorkspaceDispatchArmed {
        client: record.original.client.clone(),
        operation: record.original.intent.operation.clone(),
        reservation_revision: record.revision,
        revision: record.revision + 1,
    };
    marker.validate_against(&record).unwrap();
    for case in 0..4 {
        let mut invalid = marker.clone();
        match case {
            0 => invalid.client = WorkspaceProvisioningClient::parse("foreign").unwrap(),
            1 => invalid.operation = WorkspaceProvisioningId::generate().unwrap(),
            2 => invalid.reservation_revision += 1,
            _ => invalid.revision = record.revision,
        }
        assert!(invalid.validate_against(&record).is_err());
    }
}

#[test]
fn reservation_session_identity_matches_durable_utf8_byte_rules() {
    for session in [
        "s".repeat(128),
        "s".repeat(129),
        "é".repeat(256),
        " leading inner trailing ".into(),
        " ".into(),
    ] {
        let mut original = request();
        original.session = SessionId::new(session);
        original.validate().unwrap();
        record(original).validate().unwrap();
    }
    for session in [
        String::new(),
        "s".repeat(513),
        "é".repeat(257),
        "line\nbreak".into(),
        "nul\0byte".into(),
    ] {
        let mut original = request();
        original.session = SessionId::new(session);
        assert_eq!(
            original.validate().unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            record(original).validate().unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
}

#[test]
fn reservation_agent_identity_is_a_registered_key_not_an_editable_label() {
    for agent in ["A-z_0.9".into(), "a".repeat(128)] {
        let mut original = request();
        original.intent.target.agent = WorkspaceDraftAgent::Session { agent };
        original.validate().unwrap();
        record(original).validate().unwrap();
    }
    for agent in [
        "a".repeat(129),
        "a b".into(),
        "é".into(),
        "agent/name".into(),
        String::new(),
    ] {
        let mut original = request();
        original.intent.target.agent = WorkspaceDraftAgent::Session { agent };
        assert_eq!(
            original.validate().unwrap_err().code,
            ErrorCode::InvalidInput
        );
        // Matching original/effective labels must not turn an invalid key into a valid receipt.
        assert_eq!(
            record(original).validate().unwrap_err().code,
            ErrorCode::InvalidInput
        );
    }
}
