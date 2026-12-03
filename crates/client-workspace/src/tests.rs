use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;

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
    let backend = octarium_api::BackendId::parse("test").unwrap();
    Lease {
        key: WorkspaceKey {
            backend: backend.clone(),
            workspace: octarium_domain::workspace::WorkspaceId::parse("test").unwrap(),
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
