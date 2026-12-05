use octarium_api::BackendId;
use octarium_domain::{SessionId, workspace::WorkspaceId};

use super::*;

fn scope(request: u64, epoch: u128, workspace: &str) -> Scope {
    let backend = BackendId::parse("publication").unwrap();
    Scope {
        request,
        service: Some(ServiceId {
            backend: backend.clone(),
            epoch,
        }),
        workspace: Some(WorkspaceKey {
            backend,
            workspace: WorkspaceId::parse(workspace).unwrap(),
        }),
    }
}

fn key(name: &str) -> SessionKey {
    SessionKey {
        workspace: scope(1, 1, "workspace").workspace.unwrap(),
        session: SessionId::new(name),
    }
}

#[test]
fn reset_discards_older_keys_and_stays_pending_until_taken() {
    let mut pending = Invalidations::default();
    pending.record(scope(1, 1, "workspace"), [key("before")], false);
    pending.record(scope(1, 1, "workspace"), [key("a")], true);
    pending.record(scope(1, 1, "workspace"), [key("b"), key("a")], false);
    let (keys, reset) = pending.drain();
    assert_eq!(
        keys.into_iter().collect::<HashSet<_>>(),
        HashSet::from([key("a"), key("b")])
    );
    assert!(reset);
    assert_eq!(pending.drain(), (vec![], false));
}

#[test]
fn each_scope_change_resets_even_after_the_previous_publication_was_taken() {
    let mut pending = Invalidations::default();
    pending.record(scope(1, 1, "workspace"), [key("old")], false);
    assert_eq!(pending.drain(), (vec![key("old")], false));
    for next in [
        scope(2, 1, "workspace"),
        scope(2, 2, "workspace"),
        scope(2, 2, "replacement"),
    ] {
        pending.record(next, [key("new")], false);
        assert_eq!(pending.drain(), (vec![key("new")], true));
    }
}
