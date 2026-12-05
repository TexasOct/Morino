use octarium_api::BackendId;
use octarium_domain::workspace::WorkspaceId;
use octarium_test_support::backend::ControlledBackend;

use super::*;

fn workspace() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("output-tests").unwrap(),
        workspace: WorkspaceId::new(),
    }
}
fn issue(
    registry: &OutputRegistry,
    origin: u64,
    seq: u64,
    key: &WorkspaceKey,
) -> WirePtyOutputGrant {
    registry
        .issue(
            origin,
            (seq, seq),
            key.clone(),
            ControlledBackend::for_workspace(8, key.clone()).handle(),
            7,
            (0, false),
        )
        .unwrap()
}

#[test]
fn grants_are_one_shot_and_replay_highwater_survives_redemption() {
    let registry = OutputRegistry::default();
    let key = workspace();
    registry.register(1);
    let grant = issue(&registry, 1, 1, &key);
    let lease = registry.redeem(&OutputGrant(grant.grant)).unwrap();
    assert!(!lease.revoked());
    assert!(matches!(
        registry.redeem(&OutputGrant(grant.grant)),
        Err(OutputErrorCode::Unauthorized)
    ));
    let error = registry
        .issue(1, (1, 1), key.clone(), lease.backend.clone(), 7, (0, false))
        .unwrap_err();
    assert_eq!(error.code, WireErrorCode::ResultNotRetained);
    assert!(registry.redeem(&OutputGrant([0; 32])).is_err());
    // A new attach sequence cannot revive a previously used request id.
    let error = registry
        .issue(1, (2, 1), key, lease.backend.clone(), 7, (0, false))
        .unwrap_err();
    assert_eq!(error.code, WireErrorCode::ResultNotRetained);
}

#[test]
fn workspace_release_revokes_only_matching_origin_and_never_resurrects() {
    let registry = OutputRegistry::default();
    let key = workspace();
    registry.register(1);
    registry.register(2);
    let first = issue(&registry, 1, 1, &key);
    let second = issue(&registry, 2, 1, &key);
    let lease = registry.redeem(&OutputGrant(first.grant)).unwrap();
    let sibling = registry.redeem(&OutputGrant(second.grant)).unwrap();
    let pending = issue(&registry, 1, 2, &key);
    registry.release_scope(1, &key);
    assert!(lease.revoked());
    assert!(!sibling.revoked());
    assert!(registry.redeem(&OutputGrant(pending.grant)).is_err());
    let fresh = issue(&registry, 1, 3, &key);
    assert!(
        !registry
            .redeem(&OutputGrant(fresh.grant))
            .unwrap()
            .revoked()
    );
    assert!(lease.revoked());
    registry.release_origin(2);
    assert!(sibling.revoked());
}

#[test]
fn revoked_streams_hold_global_quota_until_workers_release_their_leases() {
    let registry = OutputRegistry::default();
    let key = workspace();
    let mut leases = Vec::new();
    for origin in 1..=MAX_STREAMS as u64 {
        registry.register(origin);
        let grant = issue(&registry, origin, 1, &key);
        leases.push(registry.redeem(&OutputGrant(grant.grant)).unwrap());
        registry.release_origin(origin);
    }
    assert!(leases.iter().all(|lease| lease.revoked()));
    registry.register(1000);
    let backend = ControlledBackend::for_workspace(8, key.clone()).handle();
    assert_eq!(
        registry
            .issue(1000, (1, 1), key.clone(), backend.clone(), 7, (0, false))
            .unwrap_err()
            .code,
        WireErrorCode::QueueFull
    );
    leases.pop();
    assert!(
        registry
            .issue(1000, (1, 1), key, backend, 7, (0, false))
            .is_ok()
    );
}

#[test]
fn expiry_saturation_reclamation_and_shutdown_are_bounded() {
    let registry = OutputRegistry::default();
    let key = workspace();
    registry.register(1);
    let expired = issue(&registry, 1, 1, &key);
    registry
        .inner
        .lock()
        .unwrap()
        .origins
        .get_mut(&1)
        .unwrap()
        .grants[0]
        .until = Instant::now();
    assert!(matches!(
        registry.redeem(&OutputGrant(expired.grant)),
        Err(OutputErrorCode::Expired)
    ));
    let mut leases = Vec::new();
    for seq in 2..=PER_ORIGIN as u64 + 1 {
        let grant = issue(&registry, 1, seq, &key);
        leases.push(registry.redeem(&OutputGrant(grant.grant)).unwrap());
    }
    let backend = ControlledBackend::for_workspace(8, key.clone()).handle();
    assert_eq!(
        registry
            .issue(1, (200, 200), key.clone(), backend.clone(), 7, (0, false))
            .unwrap_err()
            .code,
        WireErrorCode::QueueFull
    );
    leases.pop();
    issue(&registry, 1, 200, &key);
    registry.shutdown();
    assert!(leases.iter().all(|lease| lease.revoked()));
    assert_eq!(
        registry
            .issue(1, (201, 201), key, backend, 7, (0, false))
            .unwrap_err()
            .code,
        WireErrorCode::Stopping
    );
}
