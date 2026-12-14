//! Isolated tests for the contained file API adapter.

use std::fs;

use octarium_api::{
    BackendId,
    error::ErrorCode,
    files::SaveTarget,
    identity::{FileKey, WorkspaceKey},
};
use octarium_domain::{
    files::LineEnding,
    workspace::{ProjectId, WorkspaceFileId, WorkspaceId},
};
use tempfile::tempdir;

use super::FileServiceAdapter;
use crate::files::service::WorkspaceService;

fn adapter(root: &std::path::Path) -> (FileServiceAdapter, WorkspaceKey) {
    let workspace_id = WorkspaceId::parse("ws-one").unwrap();
    let service = WorkspaceService::for_workspace(root, workspace_id.clone()).unwrap();
    let key = WorkspaceKey {
        backend: BackendId::parse("local").unwrap(),
        workspace: workspace_id,
    };
    (FileServiceAdapter::new(service, key.clone()), key)
}

#[test]
fn resolve_then_load_round_trips_with_a_current_generation() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").unwrap();
    let (adapter, workspace) = adapter(dir.path());

    let path = WorkspaceFileId::new("src/main.rs").unwrap();
    let key = adapter.resolve(&workspace, &path).unwrap();
    assert_eq!(key.workspace, workspace);
    assert_eq!(key.file, path);

    // A load at generation 0 (unopened) observes the on-disk baseline.
    let loaded = adapter.load(&key, 0).unwrap();
    assert_eq!(loaded.text, "fn main() {}\n");
    assert_eq!(loaded.line_ending, LineEnding::Lf);
    assert_eq!(loaded.logical_lines, 2);
}

#[test]
fn listing_projects_entries_into_scoped_api_keys() {
    let dir = tempdir().unwrap();
    fs::create_dir_all(dir.path().join("zdir")).unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    let (adapter, workspace) = adapter(dir.path());
    let entries = adapter.list_directory(&workspace, None).unwrap();
    let names: Vec<_> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, vec!["zdir", "a.txt"]);
    assert!(entries[0].is_directory);
    assert!(!entries[1].is_directory);
    for entry in &entries {
        assert_eq!(entry.file.workspace, workspace);
    }
}

#[test]
fn preview_classifies_text_binary_oversized_and_rejects_missing() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("text.txt"), "hello").unwrap();
    fs::write(dir.path().join("binary.bin"), [0xff, 0xfe]).unwrap();
    let large = fs::File::create(dir.path().join("large.txt")).unwrap();
    large
        .set_len(crate::files::service::MAX_PREVIEW_BYTES + 1)
        .unwrap();
    let (adapter, workspace) = adapter(dir.path());

    let key = |name: &str| FileKey {
        workspace: workspace.clone(),
        file: WorkspaceFileId::new(name).unwrap(),
    };
    assert!(matches!(
        adapter.preview(&key("text.txt")).unwrap(),
        octarium_api::files::Preview::Text { .. }
    ));
    assert!(matches!(
        adapter.preview(&key("binary.bin")).unwrap(),
        octarium_api::files::Preview::Binary { .. }
    ));
    assert!(matches!(
        adapter.preview(&key("large.txt")).unwrap(),
        octarium_api::files::Preview::Oversized { .. }
    ));
    let missing = adapter.preview(&key("missing.txt")).unwrap_err();
    assert_eq!(missing.code, ErrorCode::ReadFailed);
    assert!(missing.resource.is_some());
}

#[test]
fn save_advances_generation_so_a_stale_generation_is_rejected() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("doc.txt"), "original\r\n").unwrap();
    let (adapter, workspace) = adapter(dir.path());
    let file = WorkspaceFileId::new("doc.txt").unwrap();
    let key = adapter.resolve(&workspace, &file).unwrap();
    let loaded = adapter.load(&key, 0).unwrap();
    assert_eq!(loaded.line_ending, LineEnding::CrLf);

    // The editor encodes logical text to the stored convention before save, so
    // the adapter writes exactly the supplied bytes and advances generation.
    let saved = adapter
        .save(
            &key,
            0,
            "updated\r\n",
            &SaveTarget::Existing {
                expected: loaded.fingerprint.clone(),
            },
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("doc.txt")).unwrap(),
        "updated\r\n"
    );
    assert_ne!(saved.content_digest, loaded.fingerprint.content_digest);

    // Reusing the pre-save generation is refused before any effect.
    let stale = adapter.save(&key, 0, "again", &SaveTarget::RecreateConfirmed);
    assert_eq!(stale.unwrap_err().code, ErrorCode::StaleRevision);
    assert_eq!(
        adapter.load(&key, 0).unwrap_err().code,
        ErrorCode::StaleRevision
    );
    // The current generation still loads.
    assert_eq!(adapter.load(&key, 1).unwrap().text, "updated\r\n");
}

#[test]
fn conflict_after_replace_is_reported_as_a_typed_conflict() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("doc.txt"), "first").unwrap();
    let (adapter, workspace) = adapter(dir.path());
    let file = WorkspaceFileId::new("doc.txt").unwrap();
    let key = adapter.resolve(&workspace, &file).unwrap();
    let loaded = adapter.load(&key, 0).unwrap();
    fs::write(dir.path().join("doc.txt"), "externally changed").unwrap();

    let error = adapter
        .save(
            &key,
            0,
            "local",
            &SaveTarget::Existing {
                expected: loaded.fingerprint,
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.conflict.is_some());
    assert_eq!(
        fs::read_to_string(dir.path().join("doc.txt")).unwrap(),
        "externally changed"
    );
    // A failed save did not advance the generation.
    assert!(adapter.load(&key, 0).is_ok());
}

#[test]
fn recreate_confirmed_creates_a_missing_file_under_the_same_generation() {
    let dir = tempdir().unwrap();
    let (adapter, workspace) = adapter(dir.path());
    let file = WorkspaceFileId::new("new.txt").unwrap();
    let key = adapter.resolve(&workspace, &file).unwrap();
    // Missing file resolves to a contained identity, load fails as not found.
    assert_eq!(adapter.load(&key, 0).unwrap_err().code, ErrorCode::NotFound);
    let fingerprint = adapter
        .save(&key, 0, "created", &SaveTarget::RecreateConfirmed)
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.path().join("new.txt")).unwrap(),
        "created"
    );
    assert_eq!(fingerprint.size, 7);
    assert!(adapter.load(&key, 1).is_ok());
}

#[test]
fn a_foreign_workspace_scope_is_denied_without_touching_the_disk() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("doc.txt"), "body").unwrap();
    let (adapter, _workspace) = adapter(dir.path());
    let foreign = WorkspaceKey {
        backend: BackendId::parse("other").unwrap(),
        workspace: WorkspaceId::parse("ws-two").unwrap(),
    };
    let file = WorkspaceFileId::new("doc.txt").unwrap();
    assert_eq!(
        adapter.resolve(&foreign, &file).unwrap_err().code,
        ErrorCode::WrongBackend
    );
    let key = FileKey {
        workspace: foreign,
        file,
    };
    assert_eq!(
        adapter.load(&key, 0).unwrap_err().code,
        ErrorCode::WrongBackend
    );
}

#[test]
fn symlink_alias_converges_on_one_canonical_file_identity() {
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("actual")).unwrap();
        fs::write(dir.path().join("actual/file.txt"), "text").unwrap();
        symlink(dir.path().join("actual"), dir.path().join("alias")).unwrap();
        let (adapter, workspace) = adapter(dir.path());
        let alias = adapter
            .resolve(&workspace, &WorkspaceFileId::new("alias/file.txt").unwrap())
            .unwrap();
        let actual = adapter
            .resolve(
                &workspace,
                &WorkspaceFileId::new("actual/file.txt").unwrap(),
            )
            .unwrap();
        assert_eq!(alias.file, actual.file);
        let _ = ProjectId::from_persisted_path(dir.path());
    }
}
