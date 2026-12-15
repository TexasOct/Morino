//! Daemon-owned original operation journal. Blocking worker/headless API only.
//! No method here opens a workspace entry or executes a filesystem mutation.
use std::{
    fs::File,
    io::Read,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use octarium_api::{
    BackendError, BackendId, ErrorCode,
    files::operations::{
        FileObjectIdentity, FileOperationIntent, FileOperationKey, FileOperationRecord,
        FileOperationRefusal, FileOperationStatus,
    },
};
use serde::{Deserialize, Serialize};

use super::base::Directory;

const VERSION: u32 = 1;
const MAX_DOCUMENT_BYTES: u64 = 64 * 1024;
const RECOVERED_UNKNOWN: &str =
    "the original executor ended without a confirmed durable receipt; query only, do not replay";

#[derive(Clone, Debug)]
pub struct FileOperationJournal {
    root: PathBuf,
    backend: BackendId,
    directory: Arc<Mutex<Option<Arc<Directory>>>>,
}
impl FileOperationJournal {
    /// A dedicated private daemon directory, never client preferences/drafts or
    /// a workspace root. Construction performs no IO. Caller retains its daemon
    /// store ownership; the root must be absolute and no code may replace it or
    /// unlink live lock files.
    pub fn new(root: impl Into<PathBuf>, backend: BackendId) -> Self {
        Self {
            root: root.into(),
            backend,
            directory: Arc::new(Mutex::new(None)),
        }
    }

    /// Persist an immutable original BEFORE any effect. An existing identity
    /// returns its old receipt but never a fresh execution permission. Differing
    /// arguments conflict without altering the original document.
    pub fn prepare(&self, intent: FileOperationIntent) -> Result<FileOperationLease, BackendError> {
        intent.validate()?;
        let mut lease = self.open(&intent.key, true)?;
        if let Some(previous) = &lease.record {
            if previous.intent != intent {
                return Err(storage(
                    ErrorCode::Conflict,
                    "original file operation arguments differ",
                ));
            }
            lease.recover()?;
            return Ok(lease);
        }
        let record = FileOperationRecord {
            intent,
            revision: 1,
            status: FileOperationStatus::Prepared,
        };
        lease.replace(record)?;
        lease.fresh = true;
        Ok(lease)
    }

    /// Recover only after acquiring the stable exclusive operation lock. A live
    /// executor returns Busy, not a false crash. InFlight becomes durable Unknown;
    /// object existence, watch events and transport request ledgers are not proof.
    pub fn inspect(&self, key: &FileOperationKey) -> Result<FileOperationLease, BackendError> {
        let mut lease = self.open(key, false)?;
        lease.recover()?;
        Ok(lease)
    }

    fn open(
        &self,
        key: &FileOperationKey,
        create: bool,
    ) -> Result<FileOperationLease, BackendError> {
        if !self.root.is_absolute() {
            return Err(storage(
                ErrorCode::InvalidInput,
                "file operation journal requires an absolute private root",
            ));
        }
        if key.backend != self.backend {
            return Err(storage(
                ErrorCode::WrongBackend,
                "foreign file operation backend",
            ));
        }
        let directory = {
            let mut pinned = self.directory.lock().map_err(|_| {
                storage(ErrorCode::WorkerFailed, "journal directory owner poisoned")
            })?;
            if pinned.is_none() {
                *pinned = Some(Arc::new(Directory::open(&self.root)?));
            }
            pinned
                .as_ref()
                .expect("initialized journal directory")
                .clone()
        };
        directory.verify_path(&self.root)?;
        // Hash the full strict typed key, not a caller-controlled path. Distinct
        // workspaces/backends cannot alias merely by reusing an operation ID.
        let bytes =
            serde_json::to_vec(key).map_err(|error| storage(ErrorCode::InvalidInput, error))?;
        let stem = super::hex_digest(&bytes);
        // Inspection never allocates a per-key lock for an absent original.
        // Prepare publishes/locks that stable inode BEFORE writing a record; a
        // concurrent first prepare may linearize after this absent observation.
        let lock = directory.lock(&stem, create)?;
        let record = if lock.is_some() {
            read_record(&directory, &stem, key)?
        } else {
            if directory.read(&stem)?.is_some() {
                return Err(storage(
                    ErrorCode::ReadFailed,
                    "file operation record has no stable lock",
                ));
            }
            None
        };
        Ok(FileOperationLease {
            directory,
            _lock: lock,
            stem,
            record,
            fresh: false,
            poisoned: false,
        })
    }
}

/// Non-cloneable exclusive custody. Retain this across effect execution AND
/// receipt publication; dropping does not cancel an effect or erase its record.
/// A recovered/duplicate lease cannot call begin, even for Prepared. There is no
/// replay, reset, delete or Unknown-to-success shortcut in this API.
pub struct FileOperationLease {
    directory: Arc<Directory>,
    _lock: Option<File>,
    stem: String,
    record: Option<FileOperationRecord>,
    fresh: bool,
    poisoned: bool,
}
impl FileOperationLease {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn directory_stage(&self) -> (&File, String) {
        (
            self.directory.handle(),
            format!(".{}.create-dir", self.stem),
        )
    }

    pub fn record(&self) -> Result<Option<&FileOperationRecord>, BackendError> {
        if self.poisoned {
            return Err(storage(
                ErrorCode::UnknownOutcome,
                "journal write outcome is uncertain; inspect the original operation again",
            ));
        }
        Ok(self.record.as_ref())
    }

    /// Only the original fresh owner may proceed. Success means InFlight was
    /// synced before execution, NOT that a workspace directory grant is valid.
    /// The caller must still revalidate its live handles and exclusive effect.
    pub fn begin(&mut self) -> Result<(), BackendError> {
        if !self.fresh || !matches!(self.current()?.status, FileOperationStatus::Prepared) {
            return Err(storage(
                ErrorCode::UnknownOutcome,
                "only a fresh original file operation may begin; do not replay",
            ));
        }
        self.fresh = false;
        self.transition(FileOperationStatus::InFlight)
    }

    /// The trusted effect owner supplies identity only after its exclusive
    /// create and required workspace-entry/directory durability have succeeded.
    /// Journal durability does not supply that filesystem guarantee by itself.
    pub fn complete(&mut self, entry: FileObjectIdentity) -> Result<(), BackendError> {
        if !matches!(self.current()?.status, FileOperationStatus::InFlight) {
            return Err(storage(
                ErrorCode::Conflict,
                "file operation is not executing",
            ));
        }
        self.transition(FileOperationStatus::Completed { entry })
    }

    /// Refusal is terminal and may assert no effect only from positive owner
    /// knowledge. If effect completion is uncertain, use unknown instead.
    pub fn refuse(
        &mut self,
        reason: FileOperationRefusal,
        detail: String,
    ) -> Result<(), BackendError> {
        match self.current()?.status {
            FileOperationStatus::Prepared if !self.fresh => {
                return Err(storage(
                    ErrorCode::UnknownOutcome,
                    "recovered file operations are query only",
                ));
            }
            FileOperationStatus::Prepared | FileOperationStatus::InFlight => {}
            _ => {
                return Err(storage(
                    ErrorCode::Conflict,
                    "file operation already has a terminal outcome",
                ));
            }
        }
        self.transition(FileOperationStatus::Refused { reason, detail })?;
        self.fresh = false;
        Ok(())
    }

    pub fn unknown(&mut self, detail: String) -> Result<(), BackendError> {
        if !matches!(self.current()?.status, FileOperationStatus::InFlight) {
            return Err(storage(
                ErrorCode::Conflict,
                "only an executing operation can become unknown",
            ));
        }
        self.transition(FileOperationStatus::Unknown { detail })
    }

    fn current(&self) -> Result<&FileOperationRecord, BackendError> {
        if self.poisoned {
            return Err(storage(
                ErrorCode::UnknownOutcome,
                "journal write outcome is uncertain; drop the lease and inspect the same original operation",
            ));
        }
        self.record
            .as_ref()
            .ok_or_else(|| storage(ErrorCode::NotFound, "file operation is not recorded"))
    }
    fn recover(&mut self) -> Result<(), BackendError> {
        if self
            .record
            .as_ref()
            .is_some_and(|record| matches!(record.status, FileOperationStatus::InFlight))
        {
            self.transition(FileOperationStatus::Unknown {
                detail: RECOVERED_UNKNOWN.into(),
            })?;
        }
        Ok(())
    }
    fn transition(&mut self, status: FileOperationStatus) -> Result<(), BackendError> {
        let mut record = self.current()?.clone();
        record.revision = record
            .revision
            .checked_add(1)
            .ok_or_else(|| storage(ErrorCode::Closed, "file operation revision exhausted"))?;
        record.status = status;
        self.replace(record)
    }
    fn replace(&mut self, record: FileOperationRecord) -> Result<(), BackendError> {
        self.replace_with(record, |directory, stem, bytes| {
            directory.write(stem, bytes)
        })
    }
    fn replace_with(
        &mut self,
        record: FileOperationRecord,
        write: impl FnOnce(&Directory, &str, &[u8]) -> Result<(), BackendError>,
    ) -> Result<(), BackendError> {
        record.validate()?;
        let bytes = serde_json::to_vec(&Document {
            version: VERSION,
            record: record.clone(),
        })
        .map_err(|error| storage(ErrorCode::WriteFailed, error))?;
        if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
            return Err(storage(
                ErrorCode::Oversized,
                "file operation document exceeds its limit",
            ));
        }
        if let Err(error) = write(&self.directory, &self.stem, &bytes) {
            // A failed directory fsync can follow a successful atomic rename.
            // Never execute/transition again from stale in-memory Prepared.
            self.poisoned = true;
            self.fresh = false;
            return Err(error);
        }
        self.record = Some(record);
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    record: FileOperationRecord,
}
fn read_record(
    directory: &Directory,
    stem: &str,
    key: &FileOperationKey,
) -> Result<Option<FileOperationRecord>, BackendError> {
    let Some(mut file) = directory.read(stem)? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.by_ref()
        .take(MAX_DOCUMENT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| storage(ErrorCode::ReadFailed, error))?;
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES {
        return Err(storage(
            ErrorCode::Oversized,
            "file operation document exceeds its limit",
        ));
    }
    let document: Document =
        serde_json::from_slice(&bytes).map_err(|error| storage(ErrorCode::ReadFailed, error))?;
    if document.version != VERSION || document.record.intent.key != *key {
        return Err(storage(
            ErrorCode::InvalidInput,
            "foreign or unsupported file operation document",
        ));
    }
    document.record.validate()?;
    // Confirm uncertain post-rename durability before adopting a receipt.
    directory.sync(&file)?;
    Ok(Some(document.record))
}
fn storage(code: ErrorCode, detail: impl std::fmt::Display) -> BackendError {
    BackendError::new(code, format!("file operation journal: {detail}"))
}

#[cfg(all(test, unix))]
mod tests {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        path::Path,
        time::{Duration, Instant},
    };

    use octarium_api::files::operations::{
        FileCreateKind, FileOperationAuthority, FileOperationId,
    };
    use octarium_domain::workspace::WorkspaceId;
    use tempfile::tempdir;

    use super::*;

    fn intent() -> FileOperationIntent {
        FileOperationIntent {
            key: FileOperationKey {
                backend: BackendId::parse("file-journal-test").unwrap(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
                operation: FileOperationId::parse("a".repeat(48)).unwrap(),
            },
            authority: FileOperationAuthority {
                service_epoch: 7,
                root: object(10),
                parent: object(11),
                parent_relative: "src/nested".into(),
            },
            kind: FileCreateKind::File,
            name: "new.txt".into(),
        }
    }
    fn object(inode: u64) -> FileObjectIdentity {
        FileObjectIdentity::Unix { device: 1, inode }
    }
    fn journal(root: &Path) -> FileOperationJournal {
        FileOperationJournal::new(root.join("journal"), intent().key.backend)
    }
    fn path(root: &Path) -> PathBuf {
        let stem = super::super::hex_digest(&serde_json::to_vec(&intent().key).unwrap());
        root.join("journal").join(format!("{stem}.json"))
    }
    fn record(lease: &FileOperationLease) -> FileOperationRecord {
        lease.record().unwrap().unwrap().clone()
    }
    fn error<T>(value: Result<T, BackendError>, code: ErrorCode) {
        assert!(matches!(value, Err(error) if error.code == code));
    }

    #[test]
    fn absent_inspection_does_not_allocate_persistent_per_operation_locks() {
        let root = tempdir().unwrap();
        let store = journal(root.path());
        for _ in 0..64 {
            let mut key = intent().key;
            key.operation = FileOperationId::generate().unwrap();
            assert!(store.inspect(&key).unwrap().record().unwrap().is_none());
        }
        assert_eq!(
            fs::read_dir(root.path().join("journal")).unwrap().count(),
            0
        );
        let absent = store.inspect(&intent().key).unwrap();
        let original = store.prepare(intent()).unwrap();
        assert!(absent.record().unwrap().is_none());
        error(store.inspect(&intent().key), ErrorCode::Busy);
        drop((absent, original));
        assert_eq!(
            record(&store.inspect(&intent().key).unwrap()).status,
            FileOperationStatus::Prepared
        );
    }

    #[test]
    fn fresh_original_is_durable_before_execution_and_complete_receipt_survives_restart() {
        let root = tempdir().unwrap();
        let store = journal(root.path());
        let mut lease = store.prepare(intent()).unwrap();
        assert_eq!(record(&lease).status, FileOperationStatus::Prepared);
        let raw: Document = serde_json::from_slice(&fs::read(path(root.path())).unwrap()).unwrap();
        assert_eq!(raw.record, record(&lease));
        error(store.inspect(&intent().key), ErrorCode::Busy);
        lease.begin().unwrap();
        assert_eq!(record(&lease).status, FileOperationStatus::InFlight);
        error(lease.begin(), ErrorCode::UnknownOutcome);
        lease.complete(object(22)).unwrap();
        let completed = record(&lease);
        assert_eq!(completed.revision, 3);
        error(lease.unknown("not allowed".into()), ErrorCode::Conflict);
        error(
            lease.refuse(FileOperationRefusal::NoEffect, "not allowed".into()),
            ErrorCode::Conflict,
        );
        drop(lease);
        let mut recovered = journal(root.path()).prepare(intent()).unwrap();
        assert_eq!(record(&recovered), completed);
        error(recovered.begin(), ErrorCode::UnknownOutcome);
    }

    #[test]
    fn interrupted_original_becomes_unknown_and_never_replays_from_entry_existence() {
        let root = tempdir().unwrap();
        let store = journal(root.path());
        let mut lease = store.prepare(intent()).unwrap();
        lease.begin().unwrap();
        fs::write(root.path().join("new.txt"), b"not an operation receipt").unwrap();
        drop(lease);
        let mut recovered = store.inspect(&intent().key).unwrap();
        assert_eq!(
            record(&recovered).status,
            FileOperationStatus::Unknown {
                detail: RECOVERED_UNKNOWN.into()
            }
        );
        let bytes = fs::read(path(root.path())).unwrap();
        error(recovered.begin(), ErrorCode::UnknownOutcome);
        error(recovered.complete(object(22)), ErrorCode::Conflict);
        drop(recovered);
        let mut same = store.prepare(intent()).unwrap();
        error(same.begin(), ErrorCode::UnknownOutcome);
        assert_eq!(fs::read(path(root.path())).unwrap(), bytes);
        assert_eq!(
            fs::read(root.path().join("new.txt")).unwrap(),
            b"not an operation receipt"
        );
    }

    #[test]
    fn duplicate_or_recovered_prepared_is_query_only_and_immutable() {
        let root = tempdir().unwrap();
        let store = journal(root.path());
        drop(store.prepare(intent()).unwrap());
        let before = fs::read(path(root.path())).unwrap();
        let mut recovered = store.prepare(intent()).unwrap();
        assert_eq!(record(&recovered).status, FileOperationStatus::Prepared);
        error(recovered.begin(), ErrorCode::UnknownOutcome);
        error(
            recovered.refuse(FileOperationRefusal::NoEffect, "invented refusal".into()),
            ErrorCode::UnknownOutcome,
        );
        drop(recovered);
        let mut inspected = store.inspect(&intent().key).unwrap();
        error(
            inspected.refuse(
                FileOperationRefusal::Denied,
                "not the original owner".into(),
            ),
            ErrorCode::UnknownOutcome,
        );
        drop(inspected);
        for changed in [
            {
                let mut value = intent();
                value.name = "different".into();
                value
            },
            {
                let mut value = intent();
                value.kind = FileCreateKind::Directory;
                value
            },
            {
                let mut value = intent();
                value.authority.parent = object(99);
                value
            },
            {
                let mut value = intent();
                value.authority.service_epoch += 1;
                value
            },
        ] {
            error(store.prepare(changed), ErrorCode::Conflict);
            assert_eq!(fs::read(path(root.path())).unwrap(), before);
        }
    }

    #[test]
    fn terminal_refusal_is_exact_and_no_effect_can_be_recorded_before_begin() {
        let root = tempdir().unwrap();
        let store = journal(root.path());
        let mut lease = store.prepare(intent()).unwrap();
        error(lease.complete(object(22)), ErrorCode::Conflict);
        let prepared = record(&lease);
        for detail in [String::new(), "x".repeat(4097)] {
            error(
                lease.refuse(FileOperationRefusal::Denied, detail),
                ErrorCode::InvalidInput,
            );
            assert_eq!(record(&lease), prepared);
        }
        lease
            .refuse(
                FileOperationRefusal::StaleAuthority,
                "captured parent changed".into(),
            )
            .unwrap();
        let receipt = record(&lease);
        assert_eq!(receipt.revision, 2);
        drop(lease);
        let mut recovered = store.prepare(intent()).unwrap();
        assert_eq!(record(&recovered), receipt);
        error(recovered.begin(), ErrorCode::UnknownOutcome);
    }

    #[test]
    fn poisoned_begin_write_never_authorizes_effect_even_when_rename_was_visible() {
        for committed in [false, true] {
            let root = tempdir().unwrap();
            let store = journal(root.path());
            let mut lease = store.prepare(intent()).unwrap();
            let mut candidate = record(&lease);
            candidate.revision = 2;
            candidate.status = FileOperationStatus::InFlight;
            error(
                lease.replace_with(candidate, |directory, stem, bytes| {
                    if committed {
                        directory.write(stem, bytes)?;
                    }
                    Err(storage(
                        ErrorCode::WriteFailed,
                        "injected uncertain begin receipt",
                    ))
                }),
                ErrorCode::WriteFailed,
            );
            error(lease.record(), ErrorCode::UnknownOutcome);
            error(lease.begin(), ErrorCode::UnknownOutcome);
            error(lease.complete(object(22)), ErrorCode::UnknownOutcome);
            drop(lease);
            let mut recovered = store.inspect(&intent().key).unwrap();
            assert!(
                matches!(record(&recovered).status,
                    FileOperationStatus::Unknown { .. } if committed
                ) || (!committed && record(&recovered).status == FileOperationStatus::Prepared)
            );
            error(recovered.begin(), ErrorCode::UnknownOutcome);
        }
    }

    #[test]
    fn uncertain_completion_reloads_same_receipt_or_unknown_never_new_execution() {
        for committed in [false, true] {
            let root = tempdir().unwrap();
            let store = journal(root.path());
            let mut lease = store.prepare(intent()).unwrap();
            lease.begin().unwrap();
            let mut candidate = record(&lease);
            candidate.revision = 3;
            candidate.status = FileOperationStatus::Completed { entry: object(22) };
            error(
                lease.replace_with(candidate, |directory, stem, bytes| {
                    if committed {
                        directory.write(stem, bytes)?;
                    }
                    Err(storage(
                        ErrorCode::WriteFailed,
                        "injected uncertain completion receipt",
                    ))
                }),
                ErrorCode::WriteFailed,
            );
            error(lease.record(), ErrorCode::UnknownOutcome);
            drop(lease);
            let mut recovered = store.inspect(&intent().key).unwrap();
            assert_eq!(
                record(&recovered).status,
                if committed {
                    FileOperationStatus::Completed { entry: object(22) }
                } else {
                    FileOperationStatus::Unknown {
                        detail: RECOVERED_UNKNOWN.into(),
                    }
                }
            );
            error(recovered.begin(), ErrorCode::UnknownOutcome);
        }
    }

    #[test]
    fn strict_documents_refuse_damage_future_foreign_and_invalid_nested_fields_without_overwrite() {
        let root = tempdir().unwrap();
        let store = journal(root.path());
        drop(store.prepare(intent()).unwrap());
        let original: serde_json::Value =
            serde_json::from_slice(&fs::read(path(root.path())).unwrap()).unwrap();
        let mut variants = vec![
            b"broken json".to_vec(),
            vec![b' '; MAX_DOCUMENT_BYTES as usize + 1],
        ];
        for mutate in [
            |value: &mut serde_json::Value| {
                value["version"] = 99.into();
            },
            |value: &mut serde_json::Value| {
                value["record"]["intent"]["key"]["backend"] = "foreign".into();
            },
            |value: &mut serde_json::Value| {
                value["record"]["intent"]["key"]["extra"] = true.into();
            },
            |value: &mut serde_json::Value| {
                value["record"]["intent"]["authority"]["root"]["extra"] = true.into();
            },
            |value: &mut serde_json::Value| {
                value["record"]["revision"] = 0.into();
            },
            |value: &mut serde_json::Value| {
                value["record"].as_object_mut().unwrap().remove("status");
            },
            |value: &mut serde_json::Value| {
                value["record"]["intent"]["name"] = "../escape".into();
            },
        ] {
            let mut value = original.clone();
            mutate(&mut value);
            variants.push(serde_json::to_vec(&value).unwrap());
        }
        for bytes in variants {
            fs::write(path(root.path()), &bytes).unwrap();
            assert!(store.inspect(&intent().key).is_err());
            assert!(store.prepare(intent()).is_err());
            assert_eq!(fs::read(path(root.path())).unwrap(), bytes);
        }
    }

    #[test]
    fn invalid_names_authority_and_foreign_backend_never_create_a_journal() {
        let root = tempdir().unwrap();
        let store = journal(root.path());
        for name in [
            "",
            ".",
            "..",
            "/absolute",
            "nested/file",
            "windows\\part",
            "line\n",
            &"x".repeat(256),
        ] {
            let mut value = intent();
            value.name = name.into();
            error(store.prepare(value), ErrorCode::InvalidInput);
        }
        for parent in ["/root", "a/../b", "a//b", "a/", ".", "a\\b"] {
            let mut value = intent();
            value.authority.parent_relative = parent.into();
            error(store.prepare(value), ErrorCode::InvalidInput);
        }
        let mut value = intent();
        value.authority.service_epoch = 0;
        error(store.prepare(value), ErrorCode::InvalidInput);
        let mut value = intent();
        value.key.backend = BackendId::parse("foreign").unwrap();
        error(store.prepare(value), ErrorCode::WrongBackend);
        assert!(!root.path().join("journal").exists());
        let relative = FileOperationJournal::new("relative-journal", intent().key.backend);
        error(relative.prepare(intent()), ErrorCode::InvalidInput);
        error(relative.inspect(&intent().key), ErrorCode::InvalidInput);
    }

    #[test]
    fn workspace_namespaces_do_not_alias_same_operation_and_missing_inspection_never_prepares() {
        let root = tempdir().unwrap();
        let store = journal(root.path());
        let mut missing = store.inspect(&intent().key).unwrap();
        assert!(missing.record().unwrap().is_none());
        error(missing.begin(), ErrorCode::UnknownOutcome);
        drop(missing);
        let original = store.prepare(intent()).unwrap();
        let mut other = intent();
        other.key.workspace = WorkspaceId::parse("other").unwrap();
        let other = store.prepare(other).unwrap();
        assert_ne!(record(&original).intent.key, record(&other).intent.key);
    }

    #[test]
    fn private_regular_nofollow_documents_locks_and_root_are_required() {
        let root = tempdir().unwrap();
        let store = journal(root.path());
        drop(store.prepare(intent()).unwrap());
        assert_eq!(
            fs::metadata(root.path().join("journal"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(path(root.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let lock = path(root.path()).with_extension("lock");
        assert_eq!(
            fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let backup = root.path().join("backup");
        fs::rename(path(root.path()), &backup).unwrap();
        symlink(&backup, path(root.path())).unwrap();
        assert!(store.inspect(&intent().key).is_err());
        fs::remove_file(path(root.path())).unwrap();
        fs::hard_link(&backup, path(root.path())).unwrap();
        assert!(store.inspect(&intent().key).is_err());
        fs::remove_file(path(root.path())).unwrap();
        fs::rename(&backup, path(root.path())).unwrap();
        fs::set_permissions(path(root.path()), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(store.inspect(&intent().key).is_err());
        fs::set_permissions(path(root.path()), fs::Permissions::from_mode(0o600)).unwrap();
        fs::remove_file(&lock).unwrap(); // no live lease here; hostile fixture only
        symlink(path(root.path()), &lock).unwrap();
        assert!(store.inspect(&intent().key).is_err());
        fs::remove_file(&lock).unwrap();
        fs::set_permissions(
            root.path().join("journal"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(store.prepare(intent()).is_err());
    }

    #[test]
    fn replaced_root_cannot_split_a_live_journal_owner_or_fence() {
        let root = tempdir().unwrap();
        let store = journal(root.path());
        let mut original = store.prepare(intent()).unwrap();
        fs::rename(root.path().join("journal"), root.path().join("moved")).unwrap();
        fs::create_dir(root.path().join("journal")).unwrap();
        fs::set_permissions(
            root.path().join("journal"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        error(
            store.clone().prepare(intent()),
            ErrorCode::ChangedDuringOperation,
        );
        original.begin().unwrap(); // retained handle writes only the pinned old root
        assert_eq!(
            fs::read_dir(root.path().join("journal")).unwrap().count(),
            0
        );
        drop(original);
    }

    #[test]
    fn fifo_document_is_rejected_without_blocking() {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let root = tempdir().unwrap();
        let store = journal(root.path());
        drop(store.prepare(intent()).unwrap());
        fs::remove_file(path(root.path())).unwrap();
        let name = CString::new(path(root.path()).as_os_str().as_bytes()).unwrap();
        // SAFETY: test owns the NUL-terminated path and creates only a fixture FIFO.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let started = Instant::now();
        assert!(store.inspect(&intent().key).is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn process_lock_and_kill_recovery_never_replay_an_unconfirmed_effect() {
        for effect in [false, true] {
            let root = tempdir().unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "persistence::file_operations::tests::child_executor",
                    "--nocapture",
                ])
                .env("OCTARIUM_FILE_JOURNAL_CHILD", root.path())
                .env(
                    "OCTARIUM_FILE_JOURNAL_EFFECT",
                    if effect { "yes" } else { "no" },
                )
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !root.path().join("ready").exists() {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "child executor exited before retaining the lease"
                );
                if Instant::now() >= deadline {
                    child.kill().unwrap();
                    child.wait().unwrap();
                    panic!("child executor never reached its retained lock");
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            let store = journal(root.path());
            error(store.prepare(intent()), ErrorCode::Busy);
            error(store.inspect(&intent().key), ErrorCode::Busy);
            child.kill().unwrap();
            assert!(!child.wait().unwrap().success());
            let mut recovered = store.inspect(&intent().key).unwrap();
            assert!(matches!(
                record(&recovered).status,
                FileOperationStatus::Unknown { .. }
            ));
            error(recovered.begin(), ErrorCode::UnknownOutcome);
            assert_eq!(root.path().join("effect").exists(), effect);
            drop(recovered);
            let mut duplicate = store.prepare(intent()).unwrap();
            error(duplicate.begin(), ErrorCode::UnknownOutcome);
        }
    }

    #[test]
    fn child_executor() {
        let Some(root) = std::env::var_os("OCTARIUM_FILE_JOURNAL_CHILD") else {
            return;
        };
        let root = PathBuf::from(root);
        let store = journal(&root);
        let mut lease = store.prepare(intent()).unwrap();
        lease.begin().unwrap();
        if std::env::var("OCTARIUM_FILE_JOURNAL_EFFECT").unwrap() == "yes" {
            let effect = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(root.join("effect"))
                .unwrap();
            effect.sync_all().unwrap();
        }
        fs::write(root.join("ready"), b"retained").unwrap();
        loop {
            std::thread::park();
        }
    }
}
