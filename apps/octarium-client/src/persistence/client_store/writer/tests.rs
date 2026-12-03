use super::*;
use crate::persistence::client_store::tests::{WAIT, layout_patch, workspace};

#[test]
fn stale_ack_does_not_clear_newer_inflight_attempt_or_failure() {
    let mut receipts = Receipts {
        durable: Revision(1),
        writing: Some(Revision(3)),
        failure: None,
    };
    let failed = BackendError::new(ErrorCode::WriteFailed, "test write failure");
    receipts.complete(Revision(2), Ok(()));
    assert_eq!(receipts.durable, Revision(1));
    assert_eq!(receipts.writing, Some(Revision(3)));
    receipts.complete(Revision(3), Err(failed.clone()));
    receipts.complete(Revision(2), Ok(()));
    assert_eq!(
        receipts.failure,
        Some(WriteFailure {
            revision: Revision(3),
            error: failed
        })
    );
    assert_eq!(receipts.durable, Revision(1));
}

#[test]
fn blocked_write_keeps_latest_layout_visible_and_older_ack_leaves_it_dirty() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let store = ClientStore::start(Document::default(), move |doc| {
        entered_tx.send(doc.revision).unwrap();
        release_rx.recv_timeout(WAIT).unwrap();
        Ok(())
    })
    .unwrap();
    let a = workspace("local", "a");
    let b = workspace("local", "b");
    let selector = Selector::layout(a.clone());
    let (initial, mut watch) = store.watch(selector.clone());
    let first = store.submit(layout_patch(&a, &initial, 410)).unwrap();
    assert_eq!(
        entered_rx.recv_timeout(WAIT).unwrap(),
        first.accepted_revision()
    );
    store
        .submit(layout_patch(
            &b,
            &store.read(&Selector::layout(b.clone())),
            290,
        ))
        .unwrap();
    let latest = store
        .submit(layout_patch(&a, &store.read(&selector), 510))
        .unwrap();
    assert_eq!(
        watch.recv_timeout(WAIT).unwrap().value.layout.regions[2].preferred_extent,
        510
    );
    assert_eq!(
        store.read(&Selector::layout(b)).value.layout.regions[2].preferred_extent,
        290
    );
    assert_eq!(
        store.read(&selector).value.layout.regions[2].preferred_extent,
        510
    );
    assert_eq!(store.flush(Duration::ZERO), FlushOutcome::TimedOut);
    release_tx.send(()).unwrap();
    assert_eq!(
        entered_rx.recv_timeout(WAIT).unwrap(),
        latest.accepted_revision()
    );
    assert_eq!(
        first.wait(WAIT),
        FlushOutcome::Durable {
            through: first.accepted_revision()
        }
    );
    assert!(store.save_status().is_dirty());
    assert_eq!(latest.wait(Duration::ZERO), FlushOutcome::TimedOut);
    // Tickets and watches do not keep the owner open, but accepted work still drains.
    drop(store);
    release_tx.send(()).unwrap();
    assert_eq!(
        latest.wait(WAIT),
        FlushOutcome::Durable {
            through: latest.accepted_revision()
        }
    );
    assert_eq!(
        watch.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}

#[test]
fn install_shutdown_freezes_admission_even_if_its_flush_times_out() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let store = ClientStore::start(Document::default(), move |doc| {
        entered_tx.send(doc.revision).unwrap();
        release_rx.recv_timeout(WAIT).unwrap();
        Ok(())
    })
    .unwrap();
    let other_writer = store.clone();
    let a = workspace("local", "a");
    let selector = Selector::layout(a.clone());
    store
        .submit(layout_patch(&a, &store.read(&selector), 410))
        .unwrap();
    entered_rx.recv_timeout(WAIT).unwrap();
    let last = other_writer
        .submit(layout_patch(&a, &store.read(&selector), 510))
        .unwrap();

    assert_eq!(
        store.freeze_and_flush(Duration::ZERO),
        FlushOutcome::TimedOut
    );
    let late = other_writer.submit(layout_patch(&a, &store.read(&selector), 610));
    assert!(matches!(late, Err(error) if error.code == ErrorCode::Closed));
    release_tx.send(()).unwrap();
    assert_eq!(
        entered_rx.recv_timeout(WAIT).unwrap(),
        last.accepted_revision()
    );
    release_tx.send(()).unwrap();
    assert_eq!(
        store.freeze_and_flush(WAIT),
        FlushOutcome::Durable {
            through: last.accepted_revision()
        }
    );
    assert_eq!(
        store.read(&selector).value.layout.regions[2].preferred_extent,
        510
    );
}

#[test]
fn failed_write_retries_latest_without_reapplying_a_patch() {
    let (tx, rx) = mpsc::channel();
    let mut attempt = 0;
    let store = ClientStore::start(Document::default(), move |doc| {
        attempt += 1;
        tx.send(doc.revision).unwrap();
        if attempt == 1 {
            Err(BackendError::new(
                ErrorCode::WriteFailed,
                "test write failure",
            ))
        } else {
            Ok(())
        }
    })
    .unwrap();
    let a = workspace("local", "a");
    let selector = Selector::layout(a.clone());
    let (_, mut watch) = store.watch(selector.clone());
    let first = store
        .submit(layout_patch(&a, &store.read(&selector), 400))
        .unwrap();
    assert!(matches!(first.wait(WAIT), FlushOutcome::Failed(_)));
    assert_eq!(rx.recv_timeout(WAIT).unwrap(), first.accepted_revision());
    let next = store
        .submit(layout_patch(&a, &store.read(&selector), 450))
        .unwrap();
    assert!(matches!(next.wait(Duration::ZERO), FlushOutcome::Failed(_)));
    let accepted = watch.recv_timeout(WAIT).unwrap();
    assert_eq!(accepted.value.layout.regions[2].preferred_extent, 450);
    assert_eq!(accepted.revision, next.accepted_revision());
    let retry = store.retry();
    assert_eq!(retry.accepted_revision(), next.accepted_revision());
    assert_eq!(
        retry.wait(WAIT),
        FlushOutcome::Durable {
            through: next.accepted_revision()
        }
    );
    assert_eq!(rx.recv_timeout(WAIT).unwrap(), next.accepted_revision());
    assert_eq!(watch.try_changed(), Ok(None));
    assert!(!store.save_status().is_dirty());
}

#[test]
fn prepare_and_start_on_runs_writes_on_injected_runtime_and_flushes() {
    let dir = tempfile::tempdir().unwrap();
    let prepared = ClientStore::prepare(dir.path()).unwrap();
    assert_eq!(
        ClientStore::prepare(dir.path()).err().unwrap().code,
        ErrorCode::Busy
    );
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("test-client-store")
        .build()
        .unwrap();
    let store = prepared.start_on(runtime.handle()).unwrap();
    let a = workspace("local", "a");
    let selector = Selector::layout(a.clone());
    let ticket = store
        .submit(layout_patch(&a, &store.read(&selector), 480))
        .unwrap();
    assert_eq!(
        ticket.wait(WAIT),
        FlushOutcome::Durable {
            through: ticket.accepted_revision()
        }
    );
    drop(store);
    let reopened = loop {
        match ClientStore::open_on(dir.path(), runtime.handle()) {
            Ok(store) => break store,
            Err(error) if error.code == ErrorCode::Busy => {
                std::thread::sleep(Duration::from_millis(1))
            }
            Err(error) => panic!("reopen after drop: {error}"),
        }
    };
    assert_eq!(
        reopened.read(&selector).value.layout.regions[2].preferred_extent,
        480
    );
}

#[test]
fn start_on_uses_injected_runtime_and_closes_on_save_panic() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("test-presentation-pool")
        .build()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let store = ClientStore::start_on(Document::default(), runtime.handle(), move |_| {
        tx.send((
            tokio::runtime::Handle::try_current().is_ok(),
            std::thread::current().name().map(str::to_owned),
        ))
        .unwrap();
        panic!("simulated save panic");
    })
    .unwrap();
    let a = workspace("local", "a");
    let selector = Selector::layout(a.clone());
    let (_, mut watch) = store.watch(selector.clone());
    let ticket = store
        .submit(layout_patch(&a, &store.read(&selector), 440))
        .unwrap();
    let (in_runtime, thread_name) = rx.recv_timeout(WAIT).unwrap();
    assert!(in_runtime);
    assert_eq!(thread_name.as_deref(), Some("test-presentation-pool"));
    assert!(matches!(ticket.wait(WAIT), FlushOutcome::Failed(_)));
    assert_eq!(
        watch.recv_timeout(WAIT).unwrap().revision,
        ticket.accepted_revision()
    );
    assert_eq!(
        watch.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}
