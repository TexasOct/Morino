use std::{borrow::Cow, fs};

use octarium_domain::{
    files::{
        FileFingerprint, FileOperationError, LineEnding, MAX_EDITABLE_BYTES,
        MAX_EDITABLE_LOGICAL_LINES, MAX_PREVIEW_BYTES,
        text::{encode_line_endings, logical_line_count},
    },
    workspace::{
        RestorePathError, RestoredPathStatus, WorkspaceFileId, WorkspaceId,
        WorkspaceRestoreResolver,
    },
};
use tempfile::tempdir;

use super::{
    PreviewState, WorkspaceError, WorkspaceService,
    atomic_write::{
        PortableDirectorySyncPolicy, portable_directory_sync_policy, run_portable_write,
    },
    edit::read_editable_bytes,
    read::{PreviewRead, read_preview_bytes},
};
use crate::workspaces::registry::ProjectIdExt as _;

struct CountingReader {
    bytes_read: u64,
}

impl std::io::Read for CountingReader {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        buffer.fill(b'x');
        self.bytes_read += buffer.len() as u64;
        Ok(buffer.len())
    }
}

#[cfg(unix)]
fn create_fifo(path: &std::path::Path) {
    use std::{ffi::CString, os::unix::ffi::OsStrExt as _};

    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    let result = unsafe { libc::mkfifo(path.as_ptr(), 0o600) };
    assert_eq!(
        result,
        0,
        "failed to create FIFO: {}",
        std::io::Error::last_os_error()
    );
}

#[cfg(unix)]
fn matching_open_descriptor_count(metadata: &fs::Metadata) -> usize {
    use std::{mem::MaybeUninit, os::unix::fs::MetadataExt as _};

    let descriptors = fs::read_dir("/dev/fd")
        .or_else(|_| fs::read_dir("/proc/self/fd"))
        .expect("the platform must expose open descriptors for this check");
    descriptors
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<i32>().ok())
        .filter(|descriptor| {
            let mut stat = MaybeUninit::<libc::stat>::uninit();
            if unsafe { libc::fstat(*descriptor, stat.as_mut_ptr()) } != 0 {
                return false;
            }
            let stat = unsafe { stat.assume_init() };
            stat.st_dev as u64 == metadata.dev() && stat.st_ino == metadata.ino()
        })
        .count()
}

#[cfg(unix)]
#[test]
fn readdir_null_distinguishes_eof_from_error() {
    assert!(super::atomic_write::unix_file::readdir_null_result(0).is_ok());
    let error = super::atomic_write::unix_file::readdir_null_result(libc::EIO).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EIO));
}

#[test]
fn directories_sort_before_files() {
    let directory = tempdir().unwrap();
    fs::write(directory.path().join("b.txt"), "b").unwrap();
    fs::create_dir(directory.path().join("z-dir")).unwrap();
    fs::write(directory.path().join("a.txt"), "a").unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    let nodes = service.list_dir("").unwrap();
    let names: Vec<_> = nodes.iter().map(|node| node.name.as_str()).collect();
    assert_eq!(names, vec!["z-dir", "a.txt", "b.txt"]);
}

#[cfg(unix)]
#[test]
fn list_dir_preserves_raw_names_when_the_filesystem_stores_them() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt as _, path::PathBuf};

    let directory = tempdir().unwrap();
    let raw = OsString::from_vec(b"invalid-\xff".to_vec());
    // APFS and some other filesystems reject non-UTF-8 names with EILSEQ,
    // so the raw-name listing contract is only observable where such a
    // name can exist at all.
    if fs::write(directory.path().join(&raw), "text").is_err() {
        eprintln!(
            "skipping the raw-name listing check: this filesystem rejects non-UTF-8 file names"
        );
        return;
    }
    fs::write(directory.path().join("valid.txt"), "text").unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    let nodes = service.list_dir("").unwrap();

    assert_eq!(nodes.len(), 2);
    let valid = nodes
        .iter()
        .find(|node| node.name == "valid.txt")
        .expect("the portable name must be listed");
    assert_eq!(valid.relative_path, PathBuf::from("valid.txt"));
    let raw_node = nodes
        .iter()
        .find(|node| node.relative_path.to_str().is_none())
        .expect("the raw name must be listed");
    assert_eq!(raw_node.relative_path, PathBuf::from(&raw));
    assert_eq!(raw_node.name, raw.to_string_lossy());
    assert!(!raw_node.is_directory);
    assert!(!raw_node.is_symlink);
    assert_eq!(raw_node.size, Some(4));
    assert!(
        WorkspaceFileId::new(&raw_node.relative_path).is_err(),
        "a raw name must still be refused by the file identity layer"
    );
}

#[test]
fn preview_distinguishes_text_binary_oversized_and_missing() {
    let directory = tempdir().unwrap();
    fs::write(directory.path().join("text.txt"), "hello").unwrap();
    fs::write(directory.path().join("binary.bin"), [0xff, 0xfe]).unwrap();
    let oversized = fs::File::create(directory.path().join("large.txt")).unwrap();
    oversized.set_len(MAX_PREVIEW_BYTES + 1).unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();

    assert!(matches!(
        service.preview("text.txt"),
        PreviewState::Text { .. }
    ));
    assert!(matches!(
        service.preview("binary.bin"),
        PreviewState::Binary { .. }
    ));
    assert!(matches!(
        service.preview("large.txt"),
        PreviewState::Oversized { .. }
    ));
    assert!(matches!(
        service.preview("missing.txt"),
        PreviewState::Missing { .. }
    ));
}

#[test]
fn preview_reader_stops_after_the_oversized_sentinel() {
    assert_eq!(
        read_preview_bytes(std::io::repeat(b'x')).unwrap(),
        PreviewRead::Oversized
    );
}

#[test]
fn editable_reader_stops_after_the_oversized_sentinel() {
    let mut reader = CountingReader { bytes_read: 0 };
    let bytes = read_editable_bytes(&mut reader).unwrap();
    assert_eq!(bytes.len() as u64, MAX_EDITABLE_BYTES + 1);
    assert_eq!(reader.bytes_read, MAX_EDITABLE_BYTES + 1);
}

#[test]
fn portable_directory_sync_policy_is_explicit_for_each_platform_class() {
    assert_eq!(
        portable_directory_sync_policy(true),
        PortableDirectorySyncPolicy::Skip
    );
    assert_eq!(
        portable_directory_sync_policy(false),
        PortableDirectorySyncPolicy::Unsupported
    );
}

#[test]
fn unsupported_portable_write_rejects_save_and_recreate_before_mutation() {
    let directory = tempdir().unwrap();
    let original = directory.path().join("document.txt");
    fs::write(&original, "original").unwrap();
    let stage = directory.path().join(".document.tmp");
    let recreated = directory.path().join("new.txt");
    let mut calls = 0;

    let save = run_portable_write(portable_directory_sync_policy(false), || {
        calls += 1;
        fs::write(&stage, "replacement").unwrap();
        fs::rename(&stage, &original).unwrap();
        Ok(())
    });
    let recreate = run_portable_write(portable_directory_sync_policy(false), || {
        calls += 1;
        fs::write(&recreated, "new").unwrap();
        Ok(())
    });

    let unsupported = FileOperationError::WriteFailed(
        "containing-directory sync is unsupported on this platform".into(),
    );
    assert_eq!(save, Err(unsupported.clone()));
    assert_eq!(recreate, Err(unsupported));
    assert_eq!(calls, 0);
    assert_eq!(fs::read_to_string(&original).unwrap(), "original");
    assert!(!stage.exists());
    assert!(!recreated.exists());
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    assert_eq!(
        run_portable_write(portable_directory_sync_policy(true), || Ok(42)),
        Ok(42)
    );
}

#[test]
fn editable_text_enforces_utf8_binary_size_and_line_boundaries() {
    let directory = tempdir().unwrap();
    std::fs::write(
        directory.path().join("max-bytes.txt"),
        vec![b'x'; MAX_EDITABLE_BYTES as usize],
    )
    .unwrap();
    let oversized = std::fs::File::create(directory.path().join("oversized.txt")).unwrap();
    oversized.set_len(MAX_EDITABLE_BYTES + 1).unwrap();
    std::fs::write(directory.path().join("binary.txt"), b"text\0data").unwrap();
    std::fs::write(directory.path().join("encoding.txt"), [0xff, 0xfe]).unwrap();
    std::fs::write(
        directory.path().join("max-lines.txt"),
        "\n".repeat(MAX_EDITABLE_LOGICAL_LINES - 1),
    )
    .unwrap();
    std::fs::write(
        directory.path().join("too-many-lines.txt"),
        "\n".repeat(MAX_EDITABLE_LOGICAL_LINES),
    )
    .unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    let workspace_id = service.workspace_id().unwrap();

    let load = |path: &str| {
        service.load_editable_text(&workspace_id, &WorkspaceFileId::new(path).unwrap())
    };
    assert_eq!(
        load("max-bytes.txt").unwrap().text.len() as u64,
        MAX_EDITABLE_BYTES
    );
    assert!(matches!(
        load("oversized.txt"),
        Err(FileOperationError::Oversized { .. })
    ));
    assert_eq!(load("binary.txt"), Err(FileOperationError::Binary));
    assert_eq!(
        load("encoding.txt"),
        Err(FileOperationError::UnsupportedEncoding)
    );
    assert_eq!(
        load("max-lines.txt").unwrap().logical_lines,
        MAX_EDITABLE_LOGICAL_LINES
    );
    assert!(matches!(
        load("too-many-lines.txt"),
        Err(FileOperationError::TooManyLines { .. })
    ));
    assert_eq!(logical_line_count("a\r\nb\rc\n"), 4);
    assert_eq!(logical_line_count(""), 1);
    assert_eq!(logical_line_count("one\n"), 2);
    assert_eq!(logical_line_count("one\r\n"), 2);
    assert_eq!(logical_line_count("one\r"), 2);
}

fn encoded(text: &str, line_ending: LineEnding) -> String {
    encode_line_endings(text, line_ending).into_owned()
}

#[test]
fn logical_newlines_are_encoded_to_the_stored_convention() {
    // An LF or convention-free buffer is borrowed, so it costs no copy.
    assert!(matches!(
        encode_line_endings("a\nb", LineEnding::Lf),
        Cow::Borrowed(_)
    ));
    assert!(matches!(
        encode_line_endings("a\nb", LineEnding::None),
        Cow::Borrowed(_)
    ));

    assert_eq!(encoded("a\nb", LineEnding::Lf), "a\nb");
    // A CRLF buffer collapses before it expands, so a typed \n becomes CRLF.
    assert_eq!(encoded("a\r\nb", LineEnding::Lf), "a\nb");
    assert_eq!(encoded("a\nb", LineEnding::CrLf), "a\r\nb");
    assert_eq!(encoded("a\r\nb", LineEnding::CrLf), "a\r\nb");
    assert_eq!(
        encoded("a\r\nb\r\nc", LineEnding::CrLf),
        "a\r\nb\r\nc",
        "an unedited CRLF buffer round-trips byte for byte"
    );
    assert_eq!(encoded("a\nb", LineEnding::Cr), "a\rb");
    assert_eq!(encoded("a\rb", LineEnding::Cr), "a\rb");
    assert_eq!(encoded("a\nb", LineEnding::None), "a\nb");

    // Mixed and convention-free files keep the buffer exactly as it is.
    assert_eq!(
        encoded("a\r\nb\nc", LineEnding::Mixed),
        "a\r\nb\nc",
        "a file that was already mixed is never rewritten to one convention"
    );
}

#[test]
fn the_service_satisfies_the_restore_resolver_contract() {
    let directory = tempdir().unwrap();
    fs::create_dir(directory.path().join("src")).unwrap();
    fs::write(directory.path().join("src/main.rs"), "text").unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    assert_eq!(
        service.workspace_root(),
        directory.path().canonicalize().unwrap()
    );
    assert_eq!(
        service.workspace_identity().unwrap(),
        service.workspace_id().unwrap()
    );

    let file = WorkspaceFileId::new("src/main.rs").unwrap();
    assert_eq!(service.canonical_file_identity(&file).unwrap(), file);
    assert_eq!(
        service.restored_path_status(&file),
        Ok(RestoredPathStatus::File)
    );
    assert_eq!(
        service.restored_path_status(&WorkspaceFileId::new("src/gone.rs").unwrap()),
        Ok(RestoredPathStatus::Missing)
    );
    let directory_id = WorkspaceFileId::new("src").unwrap();
    assert_eq!(
        service.restored_path_status(&directory_id),
        Ok(RestoredPathStatus::Directory)
    );
    assert_eq!(
        service.canonical_file_identity(&directory_id),
        Err(RestorePathError::Unreadable(
            "workspace file path points to a directory".into()
        ))
    );
}

#[cfg(unix)]
#[test]
fn workspace_identity_resolves_a_symlinked_root() {
    use std::os::unix::fs::symlink;

    let directory = tempdir().unwrap();
    fs::create_dir(directory.path().join("actual")).unwrap();
    symlink(
        directory.path().join("actual"),
        directory.path().join("alias"),
    )
    .unwrap();

    let alias = directory.path().join("alias");
    let expected = octarium_domain::workspace::ProjectId::from_canonical_root(
        &directory.path().join("actual"),
    )
    .unwrap();
    assert_eq!(
        octarium_domain::workspace::ProjectId::from_canonical_root(&alias).unwrap(),
        expected
    );
    let encoded_alias = serde_json::to_string(alias.to_str().unwrap()).unwrap();
    assert_eq!(
        serde_json::from_str::<octarium_domain::workspace::ProjectId>(&encoded_alias)
            .unwrap()
            .as_path(),
        alias.as_path()
    );
}

#[test]
fn save_preserves_line_endings_and_rejects_external_changes() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("document.txt");
    std::fs::write(&path, "first\r\nsecond\r\n").unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    let workspace_id = service.workspace_id().unwrap();
    let file_id = WorkspaceFileId::new("document.txt").unwrap();
    let loaded = service.load_editable_text(&workspace_id, &file_id).unwrap();
    assert_eq!(loaded.line_ending, LineEnding::CrLf);

    let saved = service
        .save_existing_file(&workspace_id, &file_id, &loaded.fingerprint, &loaded.text)
        .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), loaded.text);

    std::fs::write(&path, "externally changed and longer").unwrap();
    assert!(matches!(
        service.save_existing_file(&workspace_id, &file_id, &saved, "local change"),
        Err(FileOperationError::Conflict(_))
    ));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "externally changed and longer"
    );
}

#[test]
fn staged_write_failure_preserves_the_original_and_removes_temp() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("document.txt");
    fs::write(&path, "original").unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    let workspace = service.workspace_id().unwrap();
    let id = WorkspaceFileId::new("document.txt").unwrap();
    let baseline = service
        .load_editable_text(&workspace, &id)
        .unwrap()
        .fingerprint;
    assert!(matches!(
        service.save_with_pre_replace(&workspace, &id, &baseline, "replacement", || {
            Err(std::io::Error::other("injected sync failure"))
        }),
        Err(FileOperationError::WriteFailed(_))
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), "original");
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn temporary_cleanup_works_without_read_permission() {
    use std::os::unix::fs::PermissionsExt as _;
    let directory = tempdir().unwrap();
    let parent = super::atomic_write::unix_file::open_root(directory.path()).unwrap();
    let (temp, guard) = super::atomic_write::unix_file::temporary(&parent).unwrap();
    temp.set_permissions(fs::Permissions::from_mode(0o200))
        .unwrap();
    drop(guard);
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[test]
fn same_size_same_mtime_rewrite_and_replacement_conflict() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("document.txt");
    fs::write(&path, "first").unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    let workspace = service.workspace_id().unwrap();
    let id = WorkspaceFileId::new("document.txt").unwrap();
    let baseline = service
        .load_editable_text(&workspace, &id)
        .unwrap()
        .fingerprint;
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, "other").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(modified))
        .unwrap();
    assert_eq!(
        service.stat_file(&workspace, &id).unwrap().modified_nanos,
        baseline.modified_nanos
    );
    assert_ne!(
        service.stat_file(&workspace, &id).unwrap().content_digest,
        baseline.content_digest
    );
    assert!(matches!(
        service.save_existing_file(&workspace, &id, &baseline, "local"),
        Err(FileOperationError::Conflict(_))
    ));
    #[cfg(unix)]
    {
        fs::write(directory.path().join("replacement.tmp"), "first").unwrap();
        fs::File::options()
            .write(true)
            .open(directory.path().join("replacement.tmp"))
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(modified))
            .unwrap();
        fs::rename(directory.path().join("replacement.tmp"), &path).unwrap();
        assert!(matches!(
            service.save_existing_file(&workspace, &id, &baseline, "local"),
            Err(FileOperationError::Conflict(_))
        ));
        assert_eq!(fs::read_to_string(path).unwrap(), "first");
    }
}

#[cfg(unix)]
#[test]
fn failed_cleanup_setup_creates_no_entry() {
    let directory = tempdir().unwrap();
    let parent = super::atomic_write::unix_file::open_root(directory.path()).unwrap();
    let name = super::atomic_write::unix_file::name(std::ffi::OsStr::new("new.txt")).unwrap();
    assert!(
        super::atomic_write::unix_file::CreatedGuard::prepare_with(&parent, name, || Err(
            std::io::Error::other("injected setup failure")
        ))
        .is_err()
    );
    assert!(
        super::atomic_write::unix_file::temporary_with_setup(&parent, || Err(
            std::io::Error::other("injected setup failure")
        ))
        .is_err()
    );
    assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[cfg(not(unix))]
#[test]
fn portable_save_rejects_parent_replacement_at_pre_replace_hook() {
    let workspace = tempdir().unwrap();
    fs::create_dir(workspace.path().join("src")).unwrap();
    fs::write(workspace.path().join("src/file.txt"), "original").unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let id = service.workspace_id().unwrap();
    let file = WorkspaceFileId::new("src/file.txt").unwrap();
    let baseline = service.load_editable_text(&id, &file).unwrap().fingerprint;
    let result = service.save_with_pre_replace(&id, &file, &baseline, "new", || {
        fs::rename(
            workspace.path().join("src"),
            workspace.path().join("parked"),
        )?;
        fs::create_dir(workspace.path().join("src"))?;
        fs::write(workspace.path().join("src/file.txt"), "outside")?;
        Ok(())
    });
    assert_eq!(result, Err(FileOperationError::ChangedDuringOperation));
    assert_eq!(
        fs::read_to_string(workspace.path().join("parked/file.txt")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(workspace.path().join("src/file.txt")).unwrap(),
        "outside"
    );
}

#[cfg(not(unix))]
#[test]
fn portable_recreate_rejects_parent_replacement_at_pre_write_hook() {
    let workspace = tempdir().unwrap();
    fs::create_dir(workspace.path().join("src")).unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let id = service.workspace_id().unwrap();
    let file = WorkspaceFileId::new("src/new.txt").unwrap();
    let result = service.recreate_with_pre_write(&id, &file, "new", || {
        fs::rename(
            workspace.path().join("src"),
            workspace.path().join("parked"),
        )?;
        fs::create_dir(workspace.path().join("src"))?;
        Ok(())
    });
    assert_eq!(result, Err(FileOperationError::ChangedDuringOperation));
    assert!(!workspace.path().join("src/new.txt").exists());
    assert!(!workspace.path().join("parked/new.txt").exists());
}

#[cfg(unix)]
#[test]
fn recreate_rejects_parent_substitution_before_any_outside_write() {
    use std::os::unix::fs::symlink;
    let workspace = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::create_dir(workspace.path().join("src")).unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let id = service.workspace_id().unwrap();
    let file = WorkspaceFileId::new("src/new.txt").unwrap();
    let result = service.recreate_with_pre_write(&id, &file, "secret", || {
        fs::rename(
            workspace.path().join("src"),
            workspace.path().join("parked"),
        )?;
        symlink(outside.path(), workspace.path().join("src"))?;
        Ok(())
    });
    assert!(matches!(result, Err(FileOperationError::Denied)));
    assert!(!outside.path().join("new.txt").exists());
    assert!(!workspace.path().join("parked/new.txt").exists());
}

#[cfg(unix)]
#[test]
fn staged_save_rejects_parent_substitution_without_outside_replacement() {
    use std::os::unix::fs::symlink;
    let workspace = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::create_dir(workspace.path().join("src")).unwrap();
    fs::write(workspace.path().join("src/document.txt"), "original").unwrap();
    fs::write(outside.path().join("document.txt"), "outside!").unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let id = service.workspace_id().unwrap();
    let file = WorkspaceFileId::new("src/document.txt").unwrap();
    let baseline = service.load_editable_text(&id, &file).unwrap().fingerprint;
    let result = service.save_with_pre_replace(&id, &file, &baseline, "new text", || {
        fs::rename(
            workspace.path().join("src"),
            workspace.path().join("parked"),
        )?;
        symlink(outside.path(), workspace.path().join("src"))?;
        Ok(())
    });
    assert!(matches!(result, Err(FileOperationError::Denied)));
    assert_eq!(
        fs::read_to_string(outside.path().join("document.txt")).unwrap(),
        "outside!"
    );
    assert_eq!(
        fs::read_to_string(workspace.path().join("parked/document.txt")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_dir(workspace.path().join("parked"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn deletion_requires_the_explicit_recreate_operation() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("document.txt");
    std::fs::write(&path, "original").unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    let workspace_id = service.workspace_id().unwrap();
    let file_id = WorkspaceFileId::new("document.txt").unwrap();
    let loaded = service.load_editable_text(&workspace_id, &file_id).unwrap();
    std::fs::remove_file(&path).unwrap();

    assert_eq!(
        service.save_existing_file(&workspace_id, &file_id, &loaded.fingerprint, "local"),
        Err(FileOperationError::Missing)
    );
    service
        .recreate_missing_file_confirmed(&workspace_id, &file_id, "local\r\ntext")
        .unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "local\r\ntext");
}

#[test]
fn editable_operations_reject_a_different_workspace_identity() {
    let workspace = tempdir().unwrap();
    std::fs::write(workspace.path().join("file.txt"), "text").unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let other_id = WorkspaceId::new();
    let file_id = WorkspaceFileId::new("file.txt").unwrap();
    assert_eq!(
        service.load_editable_text(&other_id, &file_id),
        Err(FileOperationError::Denied)
    );
    assert_eq!(
        service.stat_file(&other_id, &file_id),
        Err(FileOperationError::Denied)
    );
}

#[test]
fn same_project_worksets_reject_foreign_file_results() {
    let directory = tempdir().unwrap();
    std::fs::write(directory.path().join("file.txt"), "text").unwrap();
    let first_id = WorkspaceId::new();
    let second_id = WorkspaceId::new();
    let first = WorkspaceService::for_workspace(directory.path(), first_id.clone()).unwrap();
    let second = WorkspaceService::for_workspace(directory.path(), second_id.clone()).unwrap();
    let file = WorkspaceFileId::new("file.txt").unwrap();
    assert_eq!(first.root(), second.root());
    assert_eq!(first.workspace_id().unwrap(), first_id);
    assert_eq!(second.workspace_id().unwrap(), second_id);
    let loaded = first.load_editable_text(&first_id, &file).unwrap();
    assert_eq!(
        second.load_editable_text(&first_id, &file),
        Err(FileOperationError::Denied)
    );
    assert_eq!(
        first.stat_file(&second_id, &file),
        Err(FileOperationError::Denied)
    );
    assert_eq!(
        first.save_existing_file(&second_id, &file, &loaded.fingerprint, "foreign write"),
        Err(FileOperationError::Denied)
    );
    assert_eq!(
        first.recreate_missing_file_confirmed(
            &second_id,
            &WorkspaceFileId::new("missing.txt").unwrap(),
            "foreign creation"
        ),
        Err(FileOperationError::Denied)
    );
    assert_eq!(
        fs::read_to_string(directory.path().join("file.txt")).unwrap(),
        "text"
    );
    assert!(!directory.path().join("missing.txt").exists());
    assert_ne!(
        WorkspaceService::new(directory.path())
            .unwrap()
            .workspace_id()
            .unwrap(),
        WorkspaceService::new(directory.path())
            .unwrap()
            .workspace_id()
            .unwrap()
    );
}

#[test]
fn parent_traversal_is_denied() {
    use std::path::Path;

    let directory = tempdir().unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    assert_eq!(
        service.resolve_existing(Path::new("../outside")),
        Err(WorkspaceError::Denied)
    );
}

#[test]
fn file_identity_accepts_missing_contained_paths() {
    use std::path::Path;

    let directory = tempdir().unwrap();
    fs::create_dir(directory.path().join("src")).unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    let id = service.file_id("src/future.rs").unwrap();
    assert_eq!(id.as_path(), Path::new("src/future.rs"));
    assert_eq!(service.classify_path(&id), Ok(RestoredPathStatus::Missing));
}

#[cfg(unix)]
#[test]
fn symlink_aliases_resolve_to_one_file_identity() {
    use std::os::unix::fs::symlink;

    let directory = tempdir().unwrap();
    fs::create_dir(directory.path().join("actual")).unwrap();
    fs::write(directory.path().join("actual/file.txt"), "text").unwrap();
    symlink(
        directory.path().join("actual"),
        directory.path().join("alias"),
    )
    .unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    assert_eq!(
        service.file_id("alias/file.txt"),
        service.file_id("actual/file.txt")
    );
    assert_eq!(
        service.file_id("alias/future.txt"),
        service.file_id("actual/future.txt")
    );
}

#[cfg(unix)]
#[test]
fn symlink_escape_is_denied() {
    use std::os::unix::fs::symlink;

    let workspace = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::write(outside.path().join("secret.txt"), "secret").unwrap();
    symlink(outside.path(), workspace.path().join("escape")).unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    assert!(matches!(
        service.preview("escape/secret.txt"),
        PreviewState::Denied { .. }
    ));
    let missing = WorkspaceFileId::new("escape/missing.txt").unwrap();
    assert_eq!(service.classify_path(&missing), Err(WorkspaceError::Denied));

    let workspace_id = service.workspace_id().unwrap();
    let existing = WorkspaceFileId::new("escape/secret.txt").unwrap();
    assert_eq!(
        service.load_editable_text(&workspace_id, &existing),
        Err(FileOperationError::Denied)
    );
    assert_eq!(
        service.stat_file(&workspace_id, &existing),
        Err(FileOperationError::Denied)
    );
    assert_eq!(
        service.recreate_missing_file_confirmed(&workspace_id, &missing, "blocked"),
        Err(FileOperationError::Denied)
    );
    assert_eq!(
        service.save_existing_file(
            &workspace_id,
            &existing,
            &FileFingerprint {
                size: 6,
                modified_nanos: None,
                identity: None,
                content_digest: [0; 32],
            },
            "blocked",
        ),
        Err(FileOperationError::Denied)
    );
    let escape_node = service
        .list_dir("")
        .unwrap()
        .into_iter()
        .find(|node| node.name == "escape")
        .unwrap();
    assert!(escape_node.is_symlink);
    assert!(!escape_node.is_directory);
    assert_eq!(escape_node.size, None);
}

#[cfg(unix)]
#[test]
fn substituted_directory_never_lists_outside_entries() {
    use std::os::unix::fs::symlink;

    let workspace = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::create_dir(workspace.path().join("child")).unwrap();
    fs::write(outside.path().join("secret"), "outside").unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let result = service.list_dir_with(std::path::Path::new("child"), || {
        fs::rename(workspace.path().join("child"), workspace.path().join("old")).unwrap();
        symlink(outside.path(), workspace.path().join("child")).unwrap();
    });
    assert!(
        result.is_err(),
        "the substituted directory must not return entries"
    );
}

#[cfg(not(unix))]
#[test]
fn replaced_directory_does_not_return_entries() {
    let workspace = tempdir().unwrap();
    fs::create_dir(workspace.path().join("child")).unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let result = service.list_dir_with(std::path::Path::new("child"), || {
        fs::rename(workspace.path().join("child"), workspace.path().join("old")).unwrap();
        fs::create_dir(workspace.path().join("child")).unwrap();
        fs::write(workspace.path().join("child/secret"), "substitute").unwrap();
    });
    assert!(
        result.is_err(),
        "a replaced directory must not return entries"
    );
}

#[cfg(unix)]
#[test]
fn substituted_file_never_previews_outside_content() {
    use std::os::unix::fs::symlink;

    let workspace = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::create_dir(workspace.path().join("child")).unwrap();
    fs::write(workspace.path().join("child/note"), "inside").unwrap();
    fs::write(outside.path().join("note"), "secret").unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let preview = service.preview_with(std::path::Path::new("child/note"), || {
        fs::rename(workspace.path().join("child"), workspace.path().join("old")).unwrap();
        symlink(outside.path(), workspace.path().join("child")).unwrap();
    });
    assert!(!matches!(preview, PreviewState::Text { .. }));

    fs::remove_file(workspace.path().join("child")).unwrap();
    fs::rename(workspace.path().join("old"), workspace.path().join("child")).unwrap();
    let preview = service.preview_with(std::path::Path::new("child/note"), || {
        fs::remove_file(workspace.path().join("child/note")).unwrap();
        symlink(
            outside.path().join("note"),
            workspace.path().join("child/note"),
        )
        .unwrap();
    });
    assert!(!matches!(preview, PreviewState::Text { .. }));
}

#[cfg(unix)]
#[test]
fn editable_load_rejects_parent_symlink_substitution_without_leaking_a_descriptor() {
    use std::os::unix::fs::symlink;

    let workspace = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::create_dir(workspace.path().join("child")).unwrap();
    fs::write(workspace.path().join("child/note"), "inside").unwrap();
    fs::write(outside.path().join("note"), "outside secret").unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let workspace_id = service.workspace_id().unwrap();
    let file_id = WorkspaceFileId::new("child/note").unwrap();

    let result = service.load_editable_text_with_pre_open(&workspace_id, &file_id, || {
        fs::rename(workspace.path().join("child"), workspace.path().join("old")).unwrap();
        symlink(outside.path(), workspace.path().join("child")).unwrap();
    });

    assert!(result.is_err(), "outside content must not become editable");
    assert_eq!(
        matching_open_descriptor_count(&fs::metadata(workspace.path().join("old")).unwrap()),
        0,
        "the rejected parent handle must be closed"
    );
}

#[cfg(unix)]
#[test]
fn stat_rejects_final_symlink_substitution_without_leaking_a_descriptor() {
    use std::os::unix::fs::symlink;

    let workspace = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::write(workspace.path().join("note"), "inside").unwrap();
    fs::write(outside.path().join("note"), "outside secret").unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let workspace_id = service.workspace_id().unwrap();
    let file_id = WorkspaceFileId::new("note").unwrap();

    let result = service.stat_file_with_pre_open(&workspace_id, &file_id, || {
        fs::remove_file(workspace.path().join("note")).unwrap();
        symlink(outside.path().join("note"), workspace.path().join("note")).unwrap();
    });

    assert!(result.is_err(), "outside content must not be fingerprinted");
    assert_eq!(
        matching_open_descriptor_count(&fs::metadata(outside.path().join("note")).unwrap()),
        0,
        "the rejected outside file must not remain open"
    );
}

#[cfg(unix)]
#[test]
fn editable_load_rejects_a_fifo_without_blocking_or_leaking_a_descriptor() {
    use std::{sync::mpsc, time::Duration};

    let workspace = tempdir().unwrap();
    fs::write(workspace.path().join("note"), "inside").unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let workspace_id = service.workspace_id().unwrap();
    let file_id = WorkspaceFileId::new("note").unwrap();
    let fifo = workspace.path().join("note");
    let (sender, receiver) = mpsc::channel();

    let worker = std::thread::spawn(move || {
        let result = service.load_editable_text_with_pre_open(&workspace_id, &file_id, || {
            fs::remove_file(&fifo).unwrap();
            create_fifo(&fifo);
        });
        sender.send((result, fs::metadata(&fifo).unwrap())).unwrap();
    });
    let (result, metadata) = receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("opening a substituted FIFO must not block");
    worker.join().unwrap();

    assert_eq!(result, Err(FileOperationError::NotRegularFile));
    assert_eq!(
        matching_open_descriptor_count(&metadata),
        0,
        "the rejected FIFO must be closed"
    );
}

#[cfg(unix)]
#[test]
fn stat_rejects_a_fifo_without_blocking_or_leaking_a_descriptor() {
    use std::{sync::mpsc, time::Duration};

    let workspace = tempdir().unwrap();
    fs::write(workspace.path().join("note"), "inside").unwrap();
    let service = WorkspaceService::new(workspace.path()).unwrap();
    let workspace_id = service.workspace_id().unwrap();
    let file_id = WorkspaceFileId::new("note").unwrap();
    let fifo = workspace.path().join("note");
    let (sender, receiver) = mpsc::channel();

    let worker = std::thread::spawn(move || {
        let result = service.stat_file_with_pre_open(&workspace_id, &file_id, || {
            fs::remove_file(&fifo).unwrap();
            create_fifo(&fifo);
        });
        sender.send((result, fs::metadata(&fifo).unwrap())).unwrap();
    });
    let (result, metadata) = receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("statting a substituted FIFO must not block");
    worker.join().unwrap();

    assert_eq!(result, Err(FileOperationError::NotRegularFile));
    assert_eq!(
        matching_open_descriptor_count(&metadata),
        0,
        "the rejected FIFO must be closed"
    );
}

#[cfg(unix)]
#[test]
fn editable_operations_resolve_contained_symlink_aliases() {
    use std::os::unix::fs::symlink;

    let directory = tempdir().unwrap();
    std::fs::create_dir(directory.path().join("actual")).unwrap();
    std::fs::write(directory.path().join("actual/file.txt"), "text").unwrap();
    symlink(
        directory.path().join("actual"),
        directory.path().join("alias"),
    )
    .unwrap();
    let service = WorkspaceService::new(directory.path()).unwrap();
    let workspace_id = service.workspace_id().unwrap();
    let alias = WorkspaceFileId::new("alias/file.txt").unwrap();
    let loaded = service.load_editable_text(&workspace_id, &alias).unwrap();
    assert_eq!(
        loaded.file_id,
        WorkspaceFileId::new("actual/file.txt").unwrap()
    );
    service
        .save_existing_file(&workspace_id, &alias, &loaded.fingerprint, "changed")
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(directory.path().join("actual/file.txt")).unwrap(),
        "changed"
    );
    let alias_node = service
        .list_dir("")
        .unwrap()
        .into_iter()
        .find(|node| node.name == "alias")
        .unwrap();
    assert!(alias_node.is_symlink);
    assert!(alias_node.is_directory);
}
