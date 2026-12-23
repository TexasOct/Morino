use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use octarium_api::{BackendId, ServiceId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceId;
use octarium_ui_workspace::{
    Acquisition, WorkspaceLease, WorkspaceOwner,
    selection::{ObservedLease, Opening, SelectionRequest},
};

struct Lease {
    key: WorkspaceKey,
    daemon: ServiceId,
    invalid: AtomicBool,
    drops: Arc<AtomicUsize>,
}

impl WorkspaceLease for Lease {
    type Error = ();

    fn key(&self) -> &WorkspaceKey {
        &self.key
    }
    fn daemon_service(&self) -> Result<ServiceId, ()> {
        Ok(self.daemon.clone())
    }
    fn is_invalidated(&self) -> bool {
        self.invalid.load(Ordering::Relaxed)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::Relaxed);
    }
}

fn lease(drops: &Arc<AtomicUsize>) -> Lease {
    let backend = BackendId::parse("test").unwrap();
    Lease {
        key: WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::parse("test").unwrap(),
        },
        daemon: ServiceId { backend, epoch: 1 },
        invalid: AtomicBool::new(false),
        drops: drops.clone(),
    }
}

#[test]
fn retained_binding_shares_the_exact_lease_and_the_index_is_weak() {
    let owner = WorkspaceOwner::default();
    let drops = Arc::new(AtomicUsize::new(0));
    let original = Arc::new(lease(&drops));
    let key = original.key.clone();
    owner.remember(&original);
    let Acquisition::Retained(binding) = owner
        .select(key.clone())
        .from_daemon(original.daemon.clone(), false)
        .unwrap()
    else {
        panic!("same daemon should reuse the original lease");
    };
    let Ok((retained, _)) = binding.validate() else {
        panic!("source should match");
    };
    assert!(Arc::ptr_eq(&original, &retained));
    drop(original);
    assert!(owner.try_live(&key).is_some());
    drop(retained);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
    assert!(owner.try_live(&key).is_none());
}

#[test]
fn a_validated_lease_enters_the_index_only_when_the_same_selection_commits() {
    let owner = WorkspaceOwner::default();
    let original = Arc::new(lease(&Arc::default()));
    let selection = SelectionRequest {
        request: 7,
        key: original.key.clone(),
        hints: vec![],
    };
    let candidate = || {
        ObservedLease::validate(
            &original,
            &selection,
            &original.daemon,
            &original.daemon,
            None,
        )
        .ok()
        .expect("same workspace and daemon")
    };
    let opening = |admitted_request| Opening {
        admitted_request,
        worker_request: 7,
        target: Some(&selection.key),
    };
    let prepared = candidate();
    assert!(owner.try_live(&selection.key).is_none());
    assert!(!prepared.publish(&owner, opening(8)));
    assert!(owner.try_live(&selection.key).is_none());
    assert!(candidate().publish(&owner, opening(7)));
    assert!(Arc::ptr_eq(
        &owner.try_live(&selection.key).unwrap(),
        &original
    ));
}

#[test]
fn replacement_and_fresh_selection_never_reuse_or_revoke_the_old_lease() {
    let owner = WorkspaceOwner::default();
    let drops = Arc::new(AtomicUsize::new(0));
    let original = Arc::new(lease(&drops));
    owner.remember(&original);
    let mut replacement = original.daemon.clone();
    replacement.epoch += 1;
    assert!(matches!(
        owner
            .select(original.key.clone())
            .from_daemon(replacement, false),
        Ok(Acquisition::Fresh(_))
    ));
    assert!(matches!(
        owner
            .select(original.key.clone())
            .from_daemon(original.daemon.clone(), true),
        Ok(Acquisition::Fresh(_))
    ));
    original.invalid.store(true, Ordering::Relaxed);
    assert!(matches!(
        owner
            .select(original.key.clone())
            .from_daemon(original.daemon.clone(), false),
        Ok(Acquisition::Fresh(_))
    ));
    owner.forget(&original.key);
    assert_eq!(drops.load(Ordering::Relaxed), 0);
}
