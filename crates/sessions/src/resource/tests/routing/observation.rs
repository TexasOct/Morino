use octarium_domain::{
    SessionId,
    session::subagents::{
        SubagentEvent,
        observation::{ObservationEvent, ObservationFreshness},
    },
};

use super::{
    EventRejection, PiEvent, RoutedEvent, RuntimeEventKind, event, json, pi_event, resource,
};

fn snapshot(owner: &str, epoch: &str) -> PiEvent {
    let snapshot = serde_json::from_value(json!({"kind":"octarium.subagents.snapshot","version":1,"ownerSessionUuid":owner,"epoch":epoch,"revision":1,
        "coverage":{"complete":false,"modes":[],"limitations":[]},"roots":[{"identity":{"ownerSessionUuid":owner,"providerId":"pi-subagents","runId":"run","nodeId":"root"},"kind":"run","label":"worker","state":"running","children":[]}],
        "activeExecutions":1,"omitted":{"roots":0,"nodes":0,"history":0}})).unwrap();
    PiEvent::Subagents(SubagentEvent::Observation(ObservationEvent::Snapshot(
        Some(Box::new(snapshot)),
    )))
}
#[test]
fn observation_owner_and_generation_gate_survive_exit_and_runtime_replacement() {
    let mut owned = resource("owner");
    owned.adopt_native_session_id(SessionId::new("native-owner"));
    owned.attach_runtime(1).unwrap();
    owned.drafts_mut().prompt = "keep".into();
    assert_eq!(
        owned.route_runtime_event((pi_event("owner", 1, snapshot("foreign", "epoch-a"))).into()),
        RoutedEvent::Rejected(EventRejection::ForeignSession)
    );
    assert!(owned.conversation().subagent_observation.snapshot.is_none());
    assert_eq!(
        owned.route_runtime_event(
            (pi_event("owner", 1, snapshot("native-owner", "epoch-a"))).into()
        ),
        RoutedEvent::Applied
    );
    assert!(owned.conversation().subagent_observation.connected);
    owned.route_runtime_event((event("owner", 1, RuntimeEventKind::Exited { code: None })).into());
    assert!(!owned.conversation().subagent_observation.connected);
    assert_eq!(
        owned
            .conversation()
            .subagent_observation
            .snapshot
            .as_ref()
            .unwrap()
            .roots[0]
            .freshness,
        Some(ObservationFreshness::Disconnected)
    );
    owned.attach_runtime(2).unwrap();
    assert_eq!(
        owned.route_runtime_event(
            (pi_event("owner", 1, snapshot("native-owner", "epoch-old"))).into()
        ),
        RoutedEvent::Rejected(EventRejection::StaleGeneration)
    );
    assert_eq!(
        owned.route_runtime_event(
            (pi_event("owner", 2, snapshot("native-owner", "epoch-b"))).into()
        ),
        RoutedEvent::Applied
    );
    assert_eq!(
        owned
            .conversation()
            .subagent_observation
            .snapshot
            .as_ref()
            .unwrap()
            .epoch,
        "epoch-b"
    );
    assert_eq!(owned.drafts().prompt, "keep");
}
