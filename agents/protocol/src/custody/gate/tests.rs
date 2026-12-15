use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use super::QueueDispatchGate;

#[test]
fn authority_is_default_denied_revision_bound_and_wakes_outside_the_lock() {
    let gate = QueueDispatchGate::default();
    assert_eq!(gate.with_ready(7, || true), None);
    let wakes = Arc::new(AtomicUsize::new(0));
    let observed = wakes.clone();
    let callback_gate = gate.clone();
    gate.set_wake(Some(Arc::new(move || {
        // A wake may inspect authority: never invoke it while locked.
        assert_eq!(callback_gate.with_ready(7, || true), Some(true));
        observed.fetch_add(1, Ordering::SeqCst);
    })));
    gate.set_authority(Some(7), true);
    gate.set_authority(Some(7), true);
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    assert_eq!(gate.with_ready(6, || true), None);
    assert_eq!(gate.with_ready(7, || 42), Some(42));
    gate.set_authority(None, false);
    assert_eq!(gate.with_ready(7, || true), None);
    assert_eq!(wakes.load(Ordering::SeqCst), 1);
    gate.set_wake(None); // Drop the test callback's clone cycle.
}

#[test]
fn revocation_linearizes_after_an_already_committed_dispatch() {
    let gate = QueueDispatchGate::default();
    gate.set_authority(Some(3), true);
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let committing = gate.clone();
    let dispatch = std::thread::spawn(move || {
        committing.with_ready(3, || {
            entered_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            1
        })
    });
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let (revoked_tx, revoked_rx) = mpsc::channel();
    let revoking = gate.clone();
    let revoke = std::thread::spawn(move || {
        revoking.set_authority(None, false);
        revoked_tx.send(()).unwrap();
    });
    assert!(revoked_rx.try_recv().is_err());
    release_tx.send(()).unwrap();
    assert_eq!(dispatch.join().unwrap(), Some(1));
    revoked_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    revoke.join().unwrap();
    assert_eq!(gate.with_ready(3, || 2), None);
}

#[test]
fn panicking_commit_poison_never_grants_later_dispatch() {
    let gate = QueueDispatchGate::default();
    gate.set_authority(Some(1), true);
    assert!(std::panic::catch_unwind(|| gate.with_ready(1, || panic!("commit panicked"))).is_err());
    gate.set_authority(Some(2), true);
    assert_eq!(gate.with_ready(2, || true), None);
}

#[test]
fn unversioned_selection_still_requires_synchronized_authority() {
    let gate = QueueDispatchGate::default();
    assert_eq!(gate.with_selection(None, || true), None);
    gate.set_authority(None, true);
    assert_eq!(gate.with_selection(None, || true), Some(true));
    assert_eq!(gate.with_ready(0, || true), None);
    gate.set_authority(Some(0), true);
    assert_eq!(gate.with_selection(None, || true), None);
}
