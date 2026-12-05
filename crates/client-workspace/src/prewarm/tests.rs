use super::*;

fn source(epoch: u128) -> (WorkspaceKey, ServiceId) {
    let backend = octarium_api::BackendId::parse("prewarm-test").unwrap();
    let key = WorkspaceKey {
        backend: backend.clone(),
        workspace: octarium_domain::workspace::WorkspaceId::parse("target").unwrap(),
    };
    (key, ServiceId { backend, epoch })
}

fn selection(key: &WorkspaceKey, request: u64) -> SelectionRequest {
    SelectionRequest {
        key: key.clone(),
        request,
        hints: vec![],
    }
}

fn opening(key: &WorkspaceKey, request: u64) -> Opening<'_> {
    Opening {
        admitted_request: request,
        worker_request: request,
        target: Some(key),
    }
}

#[test]
fn clicking_an_acquiring_workspace_transfers_the_existing_task() {
    let (key, daemon) = source(1);
    let mut prewarm = Prewarm::<()>::default();
    let ticket = prewarm.admit(&key, &daemon, None).unwrap();
    assert!(matches!(
        prewarm.claim(selection(&key, 4), &daemon, |_| true),
        Claim::Pending
    ));
    assert!(matches!(
        prewarm.complete(&key, &daemon, ticket, opening(&key, 4), Some(&daemon)),
        Completion::Foreground(SelectionRequest { request: 4, .. })
    ));
}

#[test]
fn old_completion_cannot_claim_a_replacement_acquire() {
    let (key, old) = source(1);
    let (_, current) = source(2);
    let mut prewarm = Prewarm::<()>::default();
    let first = prewarm.admit(&key, &old, None).unwrap();
    assert!(matches!(
        prewarm.complete(&key, &old, first, opening(&key, 4), Some(&current)),
        Completion::Discard
    ));
    prewarm.poll_ready(|_, daemon| daemon == &current, |_| Some(true), |_| false);
    let second = prewarm.admit(&key, &current, None).unwrap();
    assert!(matches!(
        prewarm.claim(selection(&key, 4), &old, |_| true),
        Claim::Miss(_)
    ));
    assert!(matches!(
        prewarm.claim(selection(&key, 5), &current, |_| true),
        Claim::Pending
    ));
    assert!(matches!(
        prewarm.complete(&key, &old, first, opening(&key, 4), Some(&current)),
        Completion::Discard
    ));
    assert!(matches!(
        prewarm.complete(&key, &current, second, opening(&key, 5), Some(&current)),
        Completion::Foreground(SelectionRequest { request: 5, .. })
    ));
}

#[test]
fn same_key_new_request_cannot_inherit_an_unclaimed_prewarm_completion() {
    let (key, daemon) = source(1);
    let mut prewarm = Prewarm::<()>::default();
    let ticket = prewarm.admit(&key, &daemon, None).unwrap();
    assert!(matches!(
        prewarm.claim(selection(&key, 1), &daemon, |_| true),
        Claim::Pending
    ));
    assert!(matches!(
        prewarm.complete(&key, &daemon, ticket, opening(&key, 3), Some(&daemon)),
        Completion::Background
    ));
}
