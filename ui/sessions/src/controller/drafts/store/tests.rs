use std::time::Duration;

use octarium_api::{BackendId, RequestId, ServiceId, WorkspaceKey, identity::RuntimeLease};
use octarium_domain::{SessionId, workspace::WorkspaceId};
use tempfile::tempdir;

use super::*;

mod handoff;

fn fixture(root: &Path) -> (SessionDraftStore, SessionKey, QueueRecoveryKey) {
    let backend = BackendId::parse("draft-test").unwrap();
    let workspace = WorkspaceId::parse("draft-workspace").unwrap();
    let key = SessionKey {
        workspace: WorkspaceKey {
            backend: backend.clone(),
            workspace: workspace.clone(),
        },
        session: SessionId::new("draft-session"),
    };
    let service = ServiceId {
        backend: backend.clone(),
        epoch: 7,
    };
    let recovery = QueueRecoveryKey {
        operation: RequestId {
            service: service.clone(),
            sequence: 9,
        },
        lease: RuntimeLease {
            service,
            session: key.clone(),
            generation: 1,
        },
    };
    (
        SessionDraftStore::new(root, DraftScope::new(backend, workspace)),
        key,
        recovery,
    )
}
fn payload() -> ConversationDrafts {
    let image = PromptImage {
        mime_type: "image/png".into(),
        data: "AAECAw==".into(),
        display_name: Some("duplicate.png".into()),
    };
    ConversationDrafts {
        prompt: " exact caption \n".into(),
        steer: String::new(),
        follow_up: "\n".into(),
        prompt_images: vec![image.clone(), image.clone()],
        steer_images: vec![image],
        follow_up_images: Vec::new(),
        prompt_files: vec![
            PromptFile {
                name: "same.txt".into(),
                text: "exact \n中文".into()
            };
            2
        ],
        ..Default::default()
    }
}

#[test]
fn payload_and_receipt_are_one_revision_fenced_document_across_restart() {
    let directory = tempdir().unwrap();
    let (store, key, receipt) = fixture(directory.path());
    assert_eq!(store.load(&key).unwrap(), SessionDraft::default());
    let first = store
        .commit(&key, 0, payload(), vec![receipt.clone()])
        .unwrap();
    assert_eq!(first.revision(), 1);
    let (reopened, _, _) = fixture(directory.path());
    assert_eq!(reopened.load(&key).unwrap(), first);
    assert_eq!(
        reopened
            .commit(&key, 0, payload(), vec![receipt.clone()])
            .unwrap(),
        first
    );
    assert_eq!(
        reopened
            .commit(&key, 0, ConversationDrafts::default(), Vec::new())
            .unwrap_err()
            .code,
        ErrorCode::StaleRevision
    );
    let cleared = reopened
        .commit(&key, 1, ConversationDrafts::default(), Vec::new())
        .unwrap();
    assert_eq!(cleared.imported(), &[receipt]);
    assert_eq!(reopened.load(&key).unwrap(), cleared);
}

#[test]
fn directory_sync_retry_includes_existing_new_ancestors() {
    for fail_parent in [false, true] {
        let root = tempdir().unwrap();
        let ancestor = root.path().join("new-client");
        let directory = ancestor.join("backend").join("workspace");
        let failed_at = if fail_parent {
            directory.parent().unwrap()
        } else {
            &directory
        };
        let mut injected = false;
        let first = private_directory_with_sync(&directory, &mut |path| {
            if directory.exists() && path == failed_at && !injected {
                injected = true;
                return Err(std::io::Error::other("injected directory fsync failure"));
            }
            Ok(())
        });
        assert!(first.is_err());
        assert!(
            directory.is_dir(),
            "mkdir succeeded before its durability receipt failed"
        );
        let mut retried = Vec::new();
        private_directory_with_sync(&directory, &mut |path| {
            retried.push(path.to_path_buf());
            Ok(())
        })
        .unwrap();
        for required in [
            &directory,
            directory.parent().unwrap(),
            &ancestor,
            root.path(),
        ] {
            assert!(
                retried.iter().any(|path| path == required),
                "retry skipped {}",
                required.display()
            );
        }
    }
}

#[test]
fn accepted_worker_commit_survives_observer_and_port_drop() {
    let directory = tempdir().unwrap();
    let (store, key, receipt) = fixture(directory.path());
    let port = store.clone().start().unwrap();
    let accepted = port
        .commit(key.clone(), 0, payload(), vec![receipt.clone()])
        .unwrap();
    drop(accepted);
    drop(port);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let document = store.load(&key).unwrap();
        if document.revision() == 1 {
            assert_eq!(document.drafts(), &payload());
            assert_eq!(document.imported(), std::slice::from_ref(&receipt));
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "accepted write disappeared with its observer"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn blocked_document_preserves_fifo_across_ports_without_blocking_another_session() {
    use octarium_api::requests::RequestPoll;

    let directory = tempdir().unwrap();
    let (store, a, receipt) = fixture(directory.path());
    let mut b = a.clone();
    b.session = SessionId::new("other-draft-session");
    let blocked_runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .max_blocking_threads(1)
        .build()
        .unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    let (entered, occupied) = std::sync::mpsc::channel();
    blocked_runtime.spawn_blocking(move || {
        entered.send(()).unwrap();
        let _ = gate.recv();
    });
    let timeout = Duration::from_secs(5);
    occupied.recv_timeout(timeout).unwrap();
    let stalled = store.clone().start_on(blocked_runtime.handle()).unwrap();
    let ready = store.clone().start().unwrap();

    let write_a = stalled
        .commit(a.clone(), 0, payload(), vec![receipt.clone()])
        .unwrap();
    let read_a = ready.load(a.clone()).unwrap();
    let write_a_again = ready
        .commit(a.clone(), 1, ConversationDrafts::default(), vec![])
        .unwrap();
    let write_b = ready.commit(b.clone(), 0, payload(), vec![]).unwrap();
    let read_b = ready.load(b.clone()).unwrap();
    assert!(
        matches!(write_b.wait_timeout(timeout).unwrap(), RequestPoll::Ready(Ok(d)) if d.revision() == 1)
    );
    assert!(
        matches!(read_b.wait_timeout(timeout).unwrap(), RequestPoll::Ready(Ok(d)) if d.drafts() == &payload())
    );
    assert!(matches!(read_a.try_poll().unwrap(), RequestPoll::Pending));
    release.send(()).unwrap();

    assert!(
        matches!(write_a.wait_timeout(timeout).unwrap(), RequestPoll::Ready(Ok(d)) if d.revision() == 1)
    );
    assert!(
        matches!(read_a.wait_timeout(timeout).unwrap(), RequestPoll::Ready(Ok(d)) if d.revision() == 1 && d.imported() == std::slice::from_ref(&receipt))
    );
    assert!(
        matches!(write_a_again.wait_timeout(timeout).unwrap(), RequestPoll::Ready(Ok(d)) if d.revision() == 2)
    );
    assert_eq!(store.load(&a).unwrap().revision(), 2);
    assert_eq!(store.load(&b).unwrap().revision(), 1);
}

#[test]
fn stopped_executor_reports_original_failure_and_releases_document_lane() {
    use octarium_api::requests::RequestPoll;

    let directory = tempdir().unwrap();
    let (store, key, _) = fixture(directory.path());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .build()
        .unwrap();
    let stopped = store.clone().start_on(runtime.handle()).unwrap();
    drop(runtime);
    let timeout = Duration::from_secs(5);
    let write = stopped.commit(key.clone(), 0, payload(), vec![]).unwrap();
    assert!(
        matches!(write.wait_timeout(timeout).unwrap(), RequestPoll::Ready(Err(error)) if error.code == ErrorCode::WorkerFailed)
    );
    assert_eq!(store.load(&key).unwrap().revision(), 0);
    let load = store.start().unwrap().load(key).unwrap();
    assert!(
        matches!(load.wait_timeout(timeout).unwrap(), RequestPoll::Ready(Ok(d)) if d.revision() == 0)
    );
}

#[test]
fn unreadable_and_foreign_documents_are_not_replaced_or_adopted() {
    let directory = tempdir().unwrap();
    let (store, key, receipt) = fixture(directory.path());
    let mut foreign = key.clone();
    foreign.workspace.backend = BackendId::parse("foreign").unwrap();
    assert_eq!(
        store.load(&foreign).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    let mut wrong_workspace = key.clone();
    wrong_workspace.workspace.workspace = WorkspaceId::parse("other-workspace").unwrap();
    assert_eq!(
        store.load(&wrong_workspace).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    let mut bad_receipt = receipt;
    bad_receipt.lease.session = foreign;
    assert_eq!(
        store
            .commit(&key, 0, payload(), vec![bad_receipt])
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let path = store.document_path(&key);
    private_directory(path.parent().unwrap()).unwrap();
    fs::write(&path, b"partial document").unwrap();
    assert_eq!(store.load(&key).unwrap_err().code, ErrorCode::ReadFailed);
    assert_eq!(
        store
            .commit(&key, 0, payload(), Vec::new())
            .unwrap_err()
            .code,
        ErrorCode::ReadFailed
    );
    assert_eq!(fs::read(path).unwrap(), b"partial document");
}

#[cfg(unix)]
#[test]
fn another_process_lock_refuses_without_modifying_the_document() {
    let directory = tempdir().unwrap();
    let (store, key, receipt) = fixture(directory.path());
    store.commit(&key, 0, payload(), vec![receipt]).unwrap();
    let lock = lock_document(&store.document_path(&key).with_extension("lock")).unwrap();
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "controller::drafts::store::tests::child_lock_attempt",
            "--nocapture",
        ])
        .env("MORINO_DRAFT_LOCK_TEST", directory.path())
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(store.load(&key).unwrap().revision(), 1);
    drop(lock);
    assert_eq!(
        store
            .commit(&key, 1, ConversationDrafts::default(), Vec::new())
            .unwrap()
            .revision(),
        2
    );
}
#[cfg(unix)]
#[test]
fn child_lock_attempt() {
    let Some(root) = std::env::var_os("MORINO_DRAFT_LOCK_TEST") else {
        return;
    };
    let (store, key, _) = fixture(Path::new(&root));
    assert_eq!(
        store
            .commit(&key, 1, ConversationDrafts::default(), Vec::new())
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
}

#[test]
fn a_process_killed_after_commit_leaves_payload_and_proof_together() {
    let directory = tempdir().unwrap();
    let marker = directory.path().join("committed");
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "controller::drafts::store::tests::child_commit_then_wait",
            "--nocapture",
        ])
        .env("MORINO_DRAFT_CRASH_TEST", directory.path())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !marker.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "child commit did not finish"
        );
        assert!(
            child.try_wait().unwrap().is_none(),
            "child exited before commit"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let (restarted, key, receipt) = fixture(directory.path());
    let loaded = restarted.load(&key).unwrap();
    assert_eq!(loaded.drafts(), &payload());
    assert_eq!(loaded.imported(), &[receipt]);
    assert_eq!(loaded.revision(), 1);
}
#[test]
fn child_commit_then_wait() {
    let Some(root) = std::env::var_os("MORINO_DRAFT_CRASH_TEST") else {
        return;
    };
    let root = Path::new(&root);
    let (store, key, receipt) = fixture(root);
    store.commit(&key, 0, payload(), vec![receipt]).unwrap();
    fs::write(root.join("committed"), b"ready").unwrap();
    loop {
        std::thread::park();
    }
}

#[test]
fn old_document_without_file_fields_hydrates_empty_files_and_upgrade_saves_in_same_namespace() {
    let directory = tempdir().unwrap();
    let (store, key, receipt) = fixture(directory.path());
    let old = ConversationDrafts {
        prompt: "old caption".into(),
        ..Default::default()
    };
    store
        .commit(&key, 0, old.clone(), vec![receipt.clone()])
        .unwrap();
    let path = store.document_path(&key);
    let mut document: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for name in ["prompt_files", "steer_files", "follow_up_files"] {
        document["drafts"].as_object_mut().unwrap().remove(name);
    }
    fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(store.load(&key).unwrap().drafts(), &old);
    let new = payload();
    let saved = store.commit(&key, 1, new.clone(), vec![]).unwrap();
    assert_eq!(saved.revision(), 2);
    let (reopened, _, _) = fixture(directory.path());
    assert_eq!(reopened.load(&key).unwrap().drafts(), &new);
    assert_eq!(reopened.load(&key).unwrap().imported(), &[receipt]);
}

#[test]
fn explicit_receipt_and_claim_proofs_survive_legacy_writes_reload_and_validate_full_scope() {
    let directory = tempdir().unwrap();
    let (store, key, receipt) = fixture(directory.path());
    let first = store
        .commit_document(
            &key,
            SessionDraft::new(0, payload(), vec![]).with_receipt_imports(vec![receipt.clone()]),
        )
        .unwrap();
    assert!(first.imported().is_empty());
    assert!(first.claimed_imported().is_empty());
    let second = store
        .commit_document(
            &key,
            SessionDraft::new(1, payload(), vec![receipt.clone()])
                .with_claimed_imports(vec![receipt.clone()]),
        )
        .unwrap();
    assert_eq!(second.receipt_imported(), std::slice::from_ref(&receipt));
    assert_eq!(second.claimed_imported(), std::slice::from_ref(&receipt));
    // Older callers still preserve both new namespaces when clearing payload.
    let cleared = store
        .commit(&key, 2, ConversationDrafts::default(), vec![])
        .unwrap();
    let (reopened, _, _) = fixture(directory.path());
    assert_eq!(reopened.load(&key).unwrap(), cleared);
    assert_eq!(cleared.receipt_imported(), std::slice::from_ref(&receipt));
    assert_eq!(cleared.claimed_imported(), std::slice::from_ref(&receipt));
    let mut foreign = receipt.clone();
    foreign.lease.session.session = SessionId::new("other");
    assert_eq!(
        reopened
            .commit_document(
                &key,
                SessionDraft::new(3, payload(), vec![]).with_receipt_imports(vec![foreign.clone()])
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        reopened
            .commit_document(
                &key,
                SessionDraft::new(3, payload(), vec![]).with_claimed_imports(vec![foreign])
            )
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    // Both additive fields can be absent in an old document; no invented origin.
    let path = reopened.document_path(&key);
    let mut json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    json.as_object_mut().unwrap().remove("receipt_imported");
    json.as_object_mut().unwrap().remove("claimed_imported");
    fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    let old = reopened.load(&key).unwrap();
    assert_eq!(old.imported(), &[receipt]);
    assert!(old.receipt_imported().is_empty() && old.claimed_imported().is_empty());
}
