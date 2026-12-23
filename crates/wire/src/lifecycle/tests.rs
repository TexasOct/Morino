use octarium_api::{
    BackendId, WorkspaceKey,
    identity::SessionKey,
    requests::{RequestPhase, RetainedOutcome},
};
use octarium_domain::{SessionId, workspace::WorkspaceId};

use super::*;

#[test]
fn session_removal_is_a_successful_generation_independent_event() {
    let session = SessionKey {
        workspace: WorkspaceKey {
            backend: BackendId::parse("removal").unwrap(),
            workspace: WorkspaceId::new(),
        },
        session: SessionId("removed".into()),
    };
    let event = WireSubscriptionEventBody::SessionRemoved {
        session: WireSessionKey::from(&session),
    };
    let json = serde_json::to_value(&event).unwrap();
    assert_eq!(json["kind"], "session_removed");
    let restored: WireSubscriptionEventBody = serde_json::from_value(json).unwrap();
    assert_eq!(restored, event);
    let WireSubscriptionEventBody::SessionRemoved { session: restored } = restored else {
        unreachable!()
    };
    assert_eq!(restored.to_api().unwrap(), session);
}

#[test]
fn pending_retains_its_phase_and_cancelled_retains_its_work_kind() {
    for phase in [
        WireRequestPhase::Queued,
        WireRequestPhase::Executing,
        WireRequestPhase::DownstreamAccepted,
        WireRequestPhase::Completed,
    ] {
        let wire = WireRetainedOutcome::Pending { phase };
        let json = serde_json::to_value(&wire).expect("serializing pending");
        assert_eq!(json["kind"], "pending");
        assert_eq!(json["phase"], serde_json::to_value(phase).unwrap());
        let decoded: WireRetainedOutcome = serde_json::from_value(json).expect("decoding pending");
        assert_eq!(decoded, wire);
        match decoded.to_api().expect("pending converts") {
            RetainedOutcome::Pending(restored) => {
                assert_eq!(restored, phase.into());
            }
            other => panic!("pending became {other:?}"),
        }
    }

    for work in [
        WireOutcomeKind::Query,
        WireOutcomeKind::Command,
        WireOutcomeKind::Control,
    ] {
        let wire = WireRetainedOutcome::Cancelled { work };
        let json = serde_json::to_value(&wire).expect("serializing cancel");
        assert_eq!(json["kind"], "cancelled");
        assert_eq!(json["work"], serde_json::to_value(work).unwrap());
        let decoded: WireRetainedOutcome = serde_json::from_value(json).expect("decoding cancel");
        assert_eq!(decoded, wire);
        let outcome = decoded.to_api().expect("cancel converts");
        match work {
            WireOutcomeKind::Query => {
                let RetainedOutcome::Query(Err(error)) = outcome else {
                    panic!("query cancellation must stay a query");
                };
                assert_eq!(error.code, octarium_api::ErrorCode::Cancelled);
            }
            WireOutcomeKind::Command | WireOutcomeKind::Control => {
                let RetainedOutcome::Command(Err(error)) = outcome else {
                    panic!("command cancellation must stay a command");
                };
                assert_eq!(error.code, octarium_api::ErrorCode::Cancelled);
            }
        }
    }
}

#[test]
fn retained_pending_roundtrips_through_the_api_phase() {
    let api_pending = RetainedOutcome::Pending(RequestPhase::DownstreamAccepted);
    let wire = WireRetainedOutcome::try_from(&api_pending).expect("pending converts");
    assert_eq!(
        wire,
        WireRetainedOutcome::Pending {
            phase: WireRequestPhase::DownstreamAccepted,
        }
    );
}
