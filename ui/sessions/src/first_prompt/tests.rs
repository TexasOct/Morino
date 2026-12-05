use super::*;
use octarium_api::BackendId;
use octarium_domain::{SessionId, workspace::WorkspaceId};

#[test]
fn creation_follow_requires_a_matching_receipt_and_observed_row() {
    let backend = BackendId::parse("first-prompt").unwrap();
    let service = ServiceId {
        backend: backend.clone(),
        epoch: 1,
    };
    let key = SessionKey {
        workspace: WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        session: SessionId("session".into()),
    };
    let row = SessionRow::from_snapshot(
        &crate::controller::test_snapshot(&key),
        Arc::new(Vec::new()),
        0,
    );
    let rows = [row];
    let receipt = (2, key.clone());
    let active = LeafSelection {
        leaf: LeafId(0),
        primary_surface: true,
        selected: None,
    };
    let observation = Observation {
        request: 5,
        service: Some(&service),
        workspace: Some(&key.workspace),
        observing: true,
    };
    let first_prompt = Arc::new(std::sync::Mutex::new(None));
    let mut handoff = Handoff::new(first_prompt.clone());
    assert!(handoff.creating(&first_prompt, observation, active.clone(), 2));
    let previous = Observation {
        request: 4,
        ..observation
    };
    let context = |observation, navigation_blocked| CreationFollowContext {
        handoff: Some(&handoff),
        observation,
        active: &active,
        leaf: active.leaf,
        navigation_blocked,
    };
    assert!(matches!(
        creation_follow(2, None, 1, &rows, context(observation, false)),
        CreationFollow::Waiting
    ));
    assert!(matches!(
        creation_follow(1, Some(&receipt), 2, &rows, context(observation, true)),
        CreationFollow::Settled
    ));
    assert!(matches!(
        creation_follow(2, Some(&receipt), 2, &[], context(observation, false)),
        CreationFollow::Waiting
    ));
    assert!(matches!(
        creation_follow(2, Some(&receipt), 2, &rows, context(previous, true)),
        CreationFollow::Waiting
    ));
    assert!(matches!(
        creation_follow(2, Some(&receipt), 2, &rows, context(previous, false)),
        CreationFollow::Abandon
    ));
    assert!(matches!(
        creation_follow(2, Some(&receipt), 2, &rows, context(observation, false)),
        CreationFollow::Ready(row) if row.key == key && row.incarnation == Some(1)
    ));
}
