use std::{
    fs, io,
    os::unix::fs::{MetadataExt as _, symlink},
    path::Path,
};

use morino_api::{BackendId, ServiceId, WorkspaceKey};
use morino_domain::workspace::WorkspaceId;
use tempfile::{TempDir, tempdir};

use super::*;
use crate::persistence::FileOperationJournal;

struct Fixture {
    directory: TempDir,
    service: WorkspaceService,
    authority: ServiceId,
    workspace: WorkspaceKey,
    journal: FileOperationJournal,
}
impl Fixture {
    fn new() -> Self {
        let directory = tempdir().unwrap();
        let root = directory.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let workspace = WorkspaceKey {
            backend: BackendId::parse("live-create-tests").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let authority = ServiceId {
            backend: workspace.backend.clone(),
            epoch: 7,
        };
        let service = WorkspaceService::for_workspace(&root, workspace.workspace.clone()).unwrap();
        let journal =
            FileOperationJournal::new(directory.path().join("journal"), workspace.backend.clone());
        Self {
            directory,
            service,
            authority,
            workspace,
            journal,
        }
    }
    fn capture(&self, relative: impl AsRef<Path>) -> FileCreateGrant {
        self.service
            .capture_create_directory(self.authority.clone(), self.workspace.clone(), relative)
            .unwrap()
    }
    fn operation(
        &self,
        grant: &FileCreateGrant,
        kind: FileCreateKind,
        name: &str,
    ) -> FileOperationIntent {
        grant
            .intent(FileOperationId::generate().unwrap(), kind, name.into())
            .unwrap()
    }
    fn prepare(&self, name: &str) -> (FileCreateGrant, FileOperationIntent, FileOperationLease) {
        let grant = self.capture("");
        let intent = self.operation(&grant, FileCreateKind::File, name);
        let lease = self.journal.prepare(intent.clone()).unwrap();
        (grant, intent, lease)
    }
}
fn refused(record: &FileOperationRecord, reason: FileOperationRefusal) {
    assert!(
        matches!(&record.status, FileOperationStatus::Refused { reason: actual, .. } if *actual == reason),
        "{record:?}"
    );
}
fn injected() -> io::Error {
    io::Error::other("injected live-create boundary")
}

#[test]
fn exclusive_file_completion_requires_live_handle_and_durable_original() {
    let f = Fixture::new();
    let (grant, intent, lease) = f.prepare("empty.txt");
    assert_eq!(
        f.journal.inspect(&intent.key).err().unwrap().code,
        ErrorCode::Busy
    );
    assert!(!f.service.root().join("empty.txt").exists());
    let result = grant.execute(lease, &f.authority).unwrap();
    let metadata = fs::metadata(f.service.root().join("empty.txt")).unwrap();
    assert!(metadata.is_file());
    assert_eq!(metadata.len(), 0);
    assert_eq!(metadata.mode() & 0o777, 0o600);
    assert_eq!(result.revision, 3);
    assert_eq!(result.intent, intent);
    assert_eq!(
        result.status,
        FileOperationStatus::Completed {
            entry: identity(&metadata)
        }
    );
    let reopened = FileOperationJournal::new(
        f.directory.path().join("journal"),
        f.workspace.backend.clone(),
    );
    assert_eq!(
        record(&reopened.inspect(&intent.key).unwrap()).unwrap(),
        result
    );
    fs::write(f.service.root().join("empty.txt"), b"retained user bytes").unwrap();
    let duplicate = f.journal.prepare(intent).unwrap();
    assert_eq!(
        f.capture("")
            .execute(duplicate, &f.authority)
            .unwrap_err()
            .code,
        ErrorCode::UnknownOutcome
    );
    assert_eq!(
        fs::read(f.service.root().join("empty.txt")).unwrap(),
        b"retained user bytes"
    );
}

#[test]
fn collisions_never_overwrite_adopt_follow_or_block_on_existing_entries() {
    let f = Fixture::new();
    let root = f.service.root();
    fs::write(root.join("existing.txt"), b"existing").unwrap();
    fs::create_dir(root.join("folder")).unwrap();
    symlink("existing.txt", root.join("link")).unwrap();
    symlink("absent", root.join("dangling")).unwrap();
    fs::hard_link(root.join("existing.txt"), root.join("hardlink")).unwrap();
    use std::{ffi::CString, os::unix::ffi::OsStrExt as _};
    let fifo = CString::new(root.join("fifo").as_os_str().as_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    for name in [
        "existing.txt",
        "folder",
        "link",
        "dangling",
        "hardlink",
        "fifo",
    ] {
        let (grant, intent, lease) = f.prepare(name);
        let before = fs::symlink_metadata(root.join(name)).unwrap();
        let result = grant.execute(lease, &f.authority).unwrap();
        refused(&result, FileOperationRefusal::Collision);
        assert_eq!(result.revision, 3);
        assert_eq!(
            identity(&fs::symlink_metadata(root.join(name)).unwrap()),
            identity(&before)
        );
        assert_eq!(
            record(&f.journal.inspect(&intent.key).unwrap()).unwrap(),
            result
        );
    }
    assert_eq!(fs::read(root.join("existing.txt")).unwrap(), b"existing");
    assert!(!root.join("absent").exists());
}

#[test]
fn capture_rejects_foreign_scope_escaping_aliases_and_unsupported_paths() {
    let f = Fixture::new();
    let mut foreign = f.workspace.clone();
    foreign.workspace = WorkspaceId::new();
    assert!(
        f.service
            .capture_create_directory(f.authority.clone(), foreign, "")
            .is_err()
    );
    let mut foreign = f.workspace.clone();
    foreign.backend = BackendId::parse("other").unwrap();
    assert!(
        f.service
            .capture_create_directory(f.authority.clone(), foreign, "")
            .is_err()
    );
    let mut stale = f.authority.clone();
    stale.epoch = 0;
    assert!(
        f.service
            .capture_create_directory(stale, f.workspace.clone(), "")
            .is_err()
    );
    let outside = f.directory.path().join("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, f.service.root().join("escape")).unwrap();
    for path in [
        Path::new(".."),
        outside.as_path(),
        Path::new("escape"),
        Path::new("missing"),
    ] {
        assert!(
            f.service
                .capture_create_directory(f.authority.clone(), f.workspace.clone(), path)
                .is_err()
        );
    }
    fs::write(f.service.root().join("file"), "not a directory").unwrap();
    assert!(
        f.service
            .capture_create_directory(f.authority.clone(), f.workspace.clone(), "file")
            .is_err()
    );
    use std::{ffi::OsString, os::unix::ffi::OsStringExt as _};
    let unsupported = OsString::from_vec(vec![0xff]);
    // APFS rejects invalid UTF-8 at mkdir itself; other Unix filesystems may
    // allow it. Neither case can produce a serializable live capture here.
    if let Err(error) = fs::create_dir(f.service.root().join(&unsupported)) {
        assert_eq!(error.raw_os_error(), Some(libc::EILSEQ));
    }
    assert!(
        f.service
            .capture_create_directory(
                f.authority.clone(),
                f.workspace.clone(),
                Path::new(&unsupported)
            )
            .is_err()
    );
}

#[test]
fn component_validation_and_immutable_evidence_prevent_retargeting() {
    let f = Fixture::new();
    let grant = f.capture("");
    for name in [
        "",
        ".",
        "..",
        "/outside",
        "a/b",
        "a\\b",
        "bad\nname",
        "bad\0name",
        &"x".repeat(256),
    ] {
        assert!(
            grant
                .intent(
                    FileOperationId::generate().unwrap(),
                    FileCreateKind::File,
                    name.into()
                )
                .is_err()
        );
    }
    let mut intent = f.operation(&grant, FileCreateKind::File, "target");
    intent.authority.parent = FileObjectIdentity::Unix {
        device: 12,
        inode: 34,
    };
    let lease = f.journal.prepare(intent.clone()).unwrap();
    assert_eq!(
        grant.execute(lease, &f.authority).unwrap_err().code,
        ErrorCode::Conflict
    );
    let original = record(&f.journal.inspect(&intent.key).unwrap()).unwrap();
    assert_eq!(original.status, FileOperationStatus::Prepared);
    assert!(!f.service.root().join("target").exists());
}

#[test]
fn canonical_alias_capture_does_not_follow_later_alias_retargeting() {
    let f = Fixture::new();
    fs::create_dir(f.service.root().join("destination")).unwrap();
    fs::create_dir(f.service.root().join("other")).unwrap();
    symlink("destination", f.service.root().join("alias")).unwrap();
    let grant = f.capture("alias");
    let intent = f.operation(&grant, FileCreateKind::File, "target");
    assert_eq!(intent.authority.parent_relative, "destination");
    let lease = f.journal.prepare(intent).unwrap();
    fs::remove_file(f.service.root().join("alias")).unwrap();
    symlink("other", f.service.root().join("alias")).unwrap();
    assert!(matches!(
        grant.execute(lease, &f.authority).unwrap().status,
        FileOperationStatus::Completed { .. }
    ));
    assert!(f.service.root().join("destination/target").is_file());
    assert!(!f.service.root().join("other/target").exists());
}

#[test]
fn service_root_and_parent_replacements_refuse_before_any_effect() {
    for which in ["service", "root", "parent", "symlink"] {
        let f = Fixture::new();
        fs::create_dir(f.service.root().join("parent")).unwrap();
        let grant = f.capture("parent");
        let intent = f.operation(&grant, FileCreateKind::File, "target");
        let lease = f.journal.prepare(intent).unwrap();
        let mut service = f.authority.clone();
        match which {
            "service" => service.epoch += 1,
            "root" => {
                fs::rename(f.service.root(), f.directory.path().join("old-root")).unwrap();
                fs::create_dir(f.service.root()).unwrap();
                fs::create_dir(f.service.root().join("parent")).unwrap();
            }
            _ => {
                fs::rename(
                    f.service.root().join("parent"),
                    f.service.root().join("old-parent"),
                )
                .unwrap();
                if which == "symlink" {
                    symlink("old-parent", f.service.root().join("parent")).unwrap();
                } else {
                    fs::create_dir(f.service.root().join("parent")).unwrap();
                }
            }
        }
        let result = grant.execute(lease, &service).unwrap();
        refused(&result, FileOperationRefusal::StaleAuthority);
        assert_eq!(result.revision, 2);
        for path in [
            "workspace/parent/target",
            "workspace/old-parent/target",
            "old-root/parent/target",
        ] {
            assert!(
                !f.directory.path().join(path).exists(),
                "{which} created {path}"
            );
        }
    }
}

#[test]
fn replacement_during_durable_begin_is_rechecked_without_mutating_old_parent() {
    let f = Fixture::new();
    fs::create_dir(f.service.root().join("parent")).unwrap();
    let grant = f.capture("parent");
    let intent = f.operation(&grant, FileCreateKind::File, "target");
    let lease = f.journal.prepare(intent).unwrap();
    let result = grant
        .execute_with(lease, &f.authority, |stage| {
            if matches!(stage, Stage::BeforeEffect) {
                fs::rename(
                    f.service.root().join("parent"),
                    f.service.root().join("old-parent"),
                )?;
                fs::create_dir(f.service.root().join("parent"))?;
            }
            Ok(())
        })
        .unwrap();
    refused(&result, FileOperationRefusal::StaleAuthority);
    assert_eq!(result.revision, 3);
    assert!(!f.service.root().join("parent/target").exists());
    assert!(!f.service.root().join("old-parent/target").exists());
}

#[test]
fn post_effect_directory_or_entry_substitution_is_unknown_not_rollback_or_success() {
    for which in ["parent", "entry", "root"] {
        let f = Fixture::new();
        fs::create_dir(f.service.root().join("parent")).unwrap();
        let grant = f.capture("parent");
        let intent = f.operation(&grant, FileCreateKind::File, "target");
        let lease = f.journal.prepare(intent.clone()).unwrap();
        let result = grant
            .execute_with(lease, &f.authority, |stage| {
                if matches!(stage, Stage::BeforeReceipt) {
                    match which {
                        "parent" => {
                            fs::rename(
                                f.service.root().join("parent"),
                                f.service.root().join("old-parent"),
                            )?;
                            fs::create_dir(f.service.root().join("parent"))?;
                        }
                        "root" => {
                            fs::rename(f.service.root(), f.directory.path().join("old-root"))?;
                            fs::create_dir(f.service.root())?;
                        }
                        _ => {
                            fs::rename(
                                f.service.root().join("parent/target"),
                                f.service.root().join("parent/original"),
                            )?;
                            fs::write(
                                f.service.root().join("parent/target"),
                                "external replacement",
                            )?;
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
        assert!(
            matches!(result.status, FileOperationStatus::Unknown { .. }),
            "{result:?}"
        );
        assert_eq!(
            record(&f.journal.inspect(&intent.key).unwrap()).unwrap(),
            result
        );
        let original = match which {
            "parent" => "workspace/old-parent/target",
            "root" => "old-root/parent/target",
            _ => "workspace/parent/original",
        };
        assert!(
            f.directory.path().join(original).is_file(),
            "must not undo an uncertain exposed result"
        );
        if which == "entry" {
            assert_eq!(
                fs::read_to_string(f.service.root().join("parent/target")).unwrap(),
                "external replacement"
            );
        }
    }
}

#[test]
fn sync_boundaries_never_guess_success_from_an_exposed_entry_or_allow_replay() {
    for boundary in [
        Stage::BeforeEffect,
        Stage::AfterEffect,
        Stage::BeforeParentSync,
        Stage::BeforeReceipt,
    ] {
        let f = Fixture::new();
        let (grant, intent, lease) = f.prepare("target");
        let result = grant
            .execute_with(lease, &f.authority, |stage| {
                if std::mem::discriminant(&stage) == std::mem::discriminant(&boundary) {
                    Err(injected())
                } else {
                    Ok(())
                }
            })
            .unwrap();
        if matches!(boundary, Stage::BeforeEffect) {
            refused(&result, FileOperationRefusal::NoEffect);
            assert!(!f.service.root().join("target").exists());
        } else {
            assert!(matches!(result.status, FileOperationStatus::Unknown { .. }));
            assert!(f.service.root().join("target").is_file());
        }
        let duplicate = f.journal.prepare(intent.clone()).unwrap();
        assert_eq!(
            f.capture("")
                .execute(duplicate, &f.authority)
                .unwrap_err()
                .code,
            ErrorCode::UnknownOutcome
        );
        assert_eq!(
            record(&f.journal.inspect(&intent.key).unwrap()).unwrap(),
            result
        );
    }
}

fn journal_document(f: &Fixture) -> PathBuf {
    fs::read_dir(f.directory.path().join("journal"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .unwrap()
}

#[test]
fn public_execute_journal_begin_failure_never_performs_effect_or_grants_replay() {
    let f = Fixture::new();
    let (grant, intent, lease) = f.prepare("target");
    let document = journal_document(&f);
    let original = document.with_extension("retained");
    fs::rename(&document, &original).unwrap();
    fs::create_dir(&document).unwrap();
    let error = grant.execute(lease, &f.authority).unwrap_err();
    assert_eq!(error.code, ErrorCode::UnknownOutcome);
    assert!(!f.service.root().join("target").exists());
    fs::remove_dir(&document).unwrap();
    fs::rename(&original, &document).unwrap();
    let recovered = f.journal.inspect(&intent.key).unwrap();
    assert_eq!(
        record(&recovered).unwrap().status,
        FileOperationStatus::Prepared
    );
    assert_eq!(
        f.capture("")
            .execute(recovered, &f.authority)
            .unwrap_err()
            .code,
        ErrorCode::UnknownOutcome
    );
    assert!(!f.service.root().join("target").exists());
}

#[test]
fn receipt_write_failure_after_exposed_effect_is_unknown_and_original_recovers_query_only() {
    // Corrupt only the test's private journal namespace at a deterministic
    // execution boundary. The actual atomic receipt writer must fail; this is
    // not a scripted BackendError. Both completion and Unknown publication use
    // the same normalization wrapper as public execute.
    for fail_confirmation in [false, true] {
        let f = Fixture::new();
        let (grant, intent, lease) = f.prepare("target");
        let document = journal_document(&f);
        let original = document.with_extension("retained");
        let error = grant
            .execute_with(lease, &f.authority, |stage| {
                if matches!(stage, Stage::BeforeReceipt) {
                    fs::rename(&document, &original)?;
                    fs::create_dir(&document)?;
                    if fail_confirmation {
                        return Err(injected());
                    }
                }
                Ok(())
            })
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::UnknownOutcome);
        assert!(f.service.root().join("target").is_file());
        fs::remove_dir(&document).unwrap();
        fs::rename(&original, &document).unwrap();
        let recovered = f.journal.inspect(&intent.key).unwrap();
        let receipt = record(&recovered).unwrap();
        assert!(matches!(
            receipt.status,
            FileOperationStatus::Unknown { .. }
        ));
        assert_eq!(
            f.capture("")
                .execute(recovered, &f.authority)
                .unwrap_err()
                .code,
            ErrorCode::UnknownOutcome
        );
        assert_eq!(
            record(&f.journal.inspect(&intent.key).unwrap()).unwrap(),
            receipt
        );
        assert_eq!(fs::read_dir(f.service.root()).unwrap().count(), 1);
    }
}

#[test]
fn abandoned_prepared_is_query_only() {
    let f = Fixture::new();
    let (grant, intent, lease) = f.prepare("target");
    drop(lease);
    let recovered = f.journal.prepare(intent.clone()).unwrap();
    assert_eq!(
        grant.execute(recovered, &f.authority).unwrap_err().code,
        ErrorCode::UnknownOutcome
    );
    assert!(!f.service.root().join("target").exists());
    assert_eq!(
        record(&f.journal.inspect(&intent.key).unwrap())
            .unwrap()
            .status,
        FileOperationStatus::Prepared
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn folder_creation_publishes_exact_identity_and_never_replaces_an_existing_directory() {
    let f = Fixture::new();
    let create = || {
        let grant = f.capture("");
        let intent = f.operation(&grant, FileCreateKind::Directory, "folder");
        let lease = f.journal.prepare(intent.clone()).unwrap();
        (intent, grant.execute(lease, &f.authority).unwrap())
    };
    let (intent, result) = create();
    let folder = f.service.root().join("folder");
    let metadata = fs::symlink_metadata(&folder).unwrap();
    assert!(metadata.is_dir());
    assert_eq!(
        result.status,
        FileOperationStatus::Completed {
            entry: identity(&metadata)
        }
    );
    fs::write(folder.join("keep"), "original").unwrap();
    let (_, collision) = create();
    refused(&collision, FileOperationRefusal::Collision);
    assert_eq!(fs::read_to_string(folder.join("keep")).unwrap(), "original");
    assert_eq!(
        record(&f.journal.inspect(&intent.key).unwrap()).unwrap(),
        result
    );
}
