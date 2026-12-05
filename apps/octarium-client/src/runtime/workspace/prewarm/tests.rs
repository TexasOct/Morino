use super::*;

#[test]
fn clicking_an_acquiring_workspace_transfers_the_existing_task() {
    let mut prewarm = Prewarm::default();
    let backend = octarium_api::BackendId::parse("prewarm-test").unwrap();
    let key = WorkspaceKey {
        backend: backend.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::parse("target").unwrap(),
    };
    let daemon = ServiceId { backend, epoch: 1 };
    let ticket = prewarm.start(key.clone(), daemon.clone());

    assert!(matches!(
        prewarm.claim(&key, &daemon, 4, vec![]),
        Claim::Pending
    ));
    let entry = prewarm
        .finish(&key, ticket)
        .expect("existing acquire completes");
    assert_eq!(entry.selection.map(|selection| selection.request), Some(4));
    assert_eq!(prewarm.in_flight(), 0);
}

#[test]
fn old_completion_cannot_claim_a_replacement_acquire() {
    let backend = octarium_api::BackendId::parse("prewarm-test").unwrap();
    let key = WorkspaceKey {
        backend: backend.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::parse("target").unwrap(),
    };
    let old = prewarm_service(backend.clone(), 1);
    let current = prewarm_service(backend, 2);
    let mut prewarm = Prewarm::default();
    let first = prewarm.start(key.clone(), old.clone());
    prewarm.finish(&key, first).unwrap();
    let second = prewarm.start(key.clone(), current.clone());

    assert!(matches!(prewarm.claim(&key, &old, 4, vec![]), Claim::Miss));
    assert!(prewarm.finish(&key, first).is_none());
    assert!(matches!(
        prewarm.claim(&key, &current, 5, vec![]),
        Claim::Pending
    ));
    assert_eq!(
        prewarm
            .finish(&key, second)
            .unwrap()
            .selection
            .unwrap()
            .request,
        5
    );
}

fn prewarm_service(backend: octarium_api::BackendId, epoch: u128) -> ServiceId {
    ServiceId { backend, epoch }
}
