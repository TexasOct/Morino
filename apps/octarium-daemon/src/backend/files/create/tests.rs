use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use octarium_api::{
    BackendId,
    files::operations::{FileCreateKind, FileOperationId, FileOperationRefusal},
};
use octarium_domain::workspace::WorkspaceId;

use super::super::RESOURCE_IDLE;
use super::*;

struct Fixture {
    root: tempfile::TempDir,
    files: Arc<FileService>,
    workspace: WorkspaceKey,
    service: ServiceId,
    journal: FileOperationJournal,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("project")).unwrap();
        let workspace = WorkspaceKey {
            backend: BackendId::parse("create-owner").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        };
        let files = Arc::new(FileService::default());
        files.register_origin(1);
        files.acquire_scope(1, &workspace);
        Self {
            journal: FileOperationJournal::new(
                root.path().join("journal"),
                workspace.backend.clone(),
            ),
            service: ServiceId {
                backend: workspace.backend.clone(),
                epoch: 7,
            },
            root,
            files,
            workspace,
        }
    }
    fn source(&self) -> WorkspaceService {
        WorkspaceService::for_workspace(
            self.root.path().join("project"),
            self.workspace.workspace.clone(),
        )
        .unwrap()
    }
    fn capture(&self, origin: u64) -> DirectoryCapture {
        self.files
            .capture_create(
                origin,
                &self.workspace,
                &self.service,
                Path::new(""),
                || Ok(self.source()),
            )
            .unwrap()
    }
    fn admit(
        &self,
        origin: u64,
        grant: u64,
        operation: FileOperationId,
        name: &str,
    ) -> Result<AdmittedCreate, BackendError> {
        let intent = {
            let state = self.files.state.lock().unwrap();
            let capture = state
                .origins
                .values()
                .find_map(|owner| owner.creates.get(&grant))
                .map(|capture| capture.grant.authority().clone())
                .unwrap_or_else(|| FileOperationAuthority {
                    service_epoch: self.service.epoch,
                    root: octarium_api::files::operations::FileObjectIdentity::Unix {
                        device: 0,
                        inode: 0,
                    },
                    parent: octarium_api::files::operations::FileObjectIdentity::Unix {
                        device: 0,
                        inode: 0,
                    },
                    parent_relative: String::new(),
                });
            FileOperationIntent {
                key: self.key(operation),
                authority: capture,
                kind: FileCreateKind::File,
                name: name.into(),
            }
        };
        self.files
            .admit_create(origin, &self.workspace, grant, intent)
    }
    fn key(&self, operation: FileOperationId) -> FileOperationKey {
        FileOperationKey {
            backend: self.workspace.backend.clone(),
            workspace: self.workspace.workspace.clone(),
            operation,
        }
    }
}

#[test]
fn captures_are_origin_generation_scoped_bounded_and_invalid_names_do_not_consume_them() {
    let f = Fixture::new();
    f.files.register_origin(2);
    f.files.acquire_scope(2, &f.workspace);
    let capture = f.capture(1);
    assert_eq!(capture.authority.service_epoch, f.service.epoch);
    assert_eq!(
        f.admit(
            2,
            capture.grant,
            FileOperationId::generate().unwrap(),
            "wrong"
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::Denied
    );
    assert_eq!(
        f.admit(
            1,
            capture.grant,
            FileOperationId::generate().unwrap(),
            "../escape"
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::InvalidInput
    );
    let admitted = f
        .admit(
            1,
            capture.grant,
            FileOperationId::generate().unwrap(),
            "first",
        )
        .unwrap();
    assert_eq!(
        f.admit(
            1,
            capture.grant,
            FileOperationId::generate().unwrap(),
            "second"
        )
        .err()
        .unwrap()
        .code,
        ErrorCode::Denied
    );
    drop(admitted);
    let captures: Vec<_> = (0..MAX_ORIGIN_CREATES).map(|_| f.capture(1)).collect();
    let called = std::cell::Cell::new(false);
    let refused = f
        .files
        .capture_create(1, &f.workspace, &f.service, Path::new(""), || {
            called.set(true);
            Ok(f.source())
        });
    assert_eq!(refused.unwrap_err().code, ErrorCode::Busy);
    assert!(!called.get());
    f.files.release_scope(1, &f.workspace);
    f.files.acquire_scope(1, &f.workspace);
    for capture in captures {
        assert_eq!(
            f.admit(
                1,
                capture.grant,
                FileOperationId::generate().unwrap(),
                "stale"
            )
            .err()
            .unwrap()
            .code,
            ErrorCode::Denied
        );
    }
    assert_eq!(
        std::fs::read_dir(f.root.path().join("project"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn capture_io_does_not_hold_origin_lock_and_cannot_publish_after_reacquisition() {
    let f = Fixture::new();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let files = f.files.clone();
    let workspace = f.workspace.clone();
    let service = f.service.clone();
    let source = f.source();
    let job = std::thread::spawn(move || {
        files.capture_create(1, &workspace, &service, Path::new(""), || {
            entered_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
            Ok(source)
        })
    });
    entered_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(f.files.state.try_lock().is_ok());
    f.files.release_scope(1, &f.workspace);
    f.files.acquire_scope(1, &f.workspace);
    resume_tx.send(()).unwrap();
    assert_eq!(job.join().unwrap().unwrap_err().code, ErrorCode::Denied);
    let state = f.files.state.lock().unwrap();
    assert!(state.loading_creates.is_empty());
    assert!(state.origins[&1].creates.is_empty());
}

#[test]
fn release_eof_retirement_expiry_and_shutdown_revoke_unaccepted_captures() {
    for mode in 0..5 {
        let f = Fixture::new();
        let capture = f.capture(1);
        match mode {
            0 => f.files.release_scope(1, &f.workspace),
            1 => f.files.release_origin(1),
            2 => f.files.retire(&f.workspace),
            3 => {
                let mut state = f.files.state.lock().unwrap();
                state
                    .origins
                    .get_mut(&1)
                    .unwrap()
                    .creates
                    .get_mut(&capture.grant)
                    .unwrap()
                    .used = Instant::now() - RESOURCE_IDLE - Duration::from_secs(1);
            }
            _ => f.files.shutdown(),
        }
        assert_eq!(
            f.admit(
                1,
                capture.grant,
                FileOperationId::generate().unwrap(),
                "no-effect"
            )
            .err()
            .unwrap()
            .code,
            ErrorCode::Denied
        );
        assert_eq!(
            std::fs::read_dir(f.root.path().join("project"))
                .unwrap()
                .count(),
            0
        );
        assert!(!f.root.path().join("journal").exists());
    }
}

#[test]
fn accepted_original_survives_observer_loss_and_duplicates_only_return_original_receipts() {
    let f = Fixture::new();
    let capture = f.capture(1);
    let operation = FileOperationId::generate().unwrap();
    let admitted = f
        .admit(1, capture.grant, operation.clone(), "created")
        .unwrap();
    f.files.release_origin(1);
    let receipt = admitted.execute(&f.journal, &f.service).unwrap();
    assert!(matches!(
        receipt.status,
        FileOperationStatus::Completed { .. }
    ));
    let path = f.root.path().join("project/created");
    std::fs::write(&path, "keep user content").unwrap();
    f.files.register_origin(1);
    f.files.acquire_scope(1, &f.workspace);
    let capture = f.capture(1);
    let duplicate = f
        .admit(1, capture.grant, operation.clone(), "created")
        .unwrap()
        .execute(&f.journal, &f.service)
        .unwrap();
    assert_eq!(duplicate, receipt);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "keep user content");
    let capture = f.capture(1);
    assert_eq!(
        f.admit(1, capture.grant, operation.clone(), "different")
            .unwrap()
            .execute(&f.journal, &f.service)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    drop(f.journal.clone());
    let reopened =
        FileOperationJournal::new(f.root.path().join("journal"), f.workspace.backend.clone());
    assert_eq!(
        inspect(&reopened, &f.key(operation)).unwrap(),
        Some(receipt)
    );
}

#[test]
fn busy_original_is_not_recovered_and_abandoned_original_never_replays() {
    let f = Fixture::new();
    let capture = f.capture(1);
    let operation = FileOperationId::generate().unwrap();
    let admitted = f
        .admit(1, capture.grant, operation.clone(), "uncertain")
        .unwrap();
    let key = admitted.intent.key.clone();
    let mut lease = f.journal.prepare(admitted.intent.clone()).unwrap();
    lease.begin().unwrap();
    assert_eq!(inspect(&f.journal, &key).unwrap_err().code, ErrorCode::Busy);
    drop(lease);
    let original = admitted.execute(&f.journal, &f.service).unwrap();
    assert!(matches!(
        original.status,
        FileOperationStatus::Unknown { .. }
    ));
    assert!(!f.root.path().join("project/uncertain").exists());
    let capture = f.capture(1);
    let admitted = f
        .admit(
            1,
            capture.grant,
            FileOperationId::generate().unwrap(),
            "prepared",
        )
        .unwrap();
    let key = admitted.intent.key.clone();
    drop(f.journal.prepare(admitted.intent.clone()).unwrap());
    assert_eq!(
        admitted.execute(&f.journal, &f.service).unwrap_err().code,
        ErrorCode::UnknownOutcome
    );
    assert_eq!(
        inspect(&f.journal, &key).unwrap().unwrap().status,
        FileOperationStatus::Prepared
    );
    assert!(!f.root.path().join("project/prepared").exists());
}

#[test]
fn captured_root_is_not_reacquired() {
    let f = Fixture::new();
    let capture = f.capture(1);
    let admitted = f
        .admit(
            1,
            capture.grant,
            FileOperationId::generate().unwrap(),
            "stale",
        )
        .unwrap();
    std::fs::rename(
        f.root.path().join("project"),
        f.root.path().join("old-project"),
    )
    .unwrap();
    std::fs::create_dir(f.root.path().join("project")).unwrap();
    assert!(matches!(
        admitted.execute(&f.journal, &f.service).unwrap().status,
        FileOperationStatus::Refused {
            reason: FileOperationRefusal::StaleAuthority,
            ..
        }
    ));
    assert!(!f.root.path().join("project/stale").exists());
}
