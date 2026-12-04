use std::path::PathBuf;

use octarium_domain::workspace::{WorkspaceFileId, WorkspaceId};

use super::{FileNodeState, FilesTreeModel, FilesTreePath};
use crate::{
    navigator::projection::{TreeProjectionKey, TreeProjectionKind},
    ports::{WorkspaceError, WorkspaceNode},
};

mod preferences;

#[test]
fn replica_rejects_old_tokens_and_preserves_rows_while_refreshing() {
    use crate::DirectoryUpdate;
    let mut tree = FilesTreeModel::new(workspace_id(), "root", []);
    let root = tree.begin_root_load().unwrap();
    let update = |path: &str, token, entries| DirectoryUpdate {
        path: PathBuf::from(path),
        token,
        entries: Ok(entries),
    };
    tree.adopt_directory(update("", root.generation, vec![directory("src")]));
    let dir = FilesTreePath::entry("src").unwrap();
    let first = tree.expand(&dir).unwrap().pop().unwrap();
    tree.adopt_directory(update("src", first.generation, vec![file("src/before")]));
    tree.collapse(&dir).unwrap();
    assert_eq!(
        tree.replica_interest(),
        vec![(PathBuf::new(), root.generation)]
    );
    let second = tree.expand(&dir).unwrap().pop().unwrap();
    tree.adopt_directory(update("src", first.generation, vec![file("src/stale")]));
    let view = tree.projection().unwrap();
    assert_eq!(view.children[0].children[0].name, "before");
    tree.adopt_directory(update("src", second.generation, vec![file("src/after")]));
    tree.refresh_replica_root().unwrap();
    let view = tree.projection().unwrap();
    assert_eq!(view.children[0].children[0].name, "after");
}

fn workspace_id() -> WorkspaceId {
    WorkspaceId::new()
}

fn directory(path: &str) -> WorkspaceNode {
    WorkspaceNode {
        name: PathBuf::from(path)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        relative_path: PathBuf::from(path),
        is_directory: true,
        is_symlink: false,
        size: None,
        modified: None,
    }
}

fn file(path: &str) -> WorkspaceNode {
    WorkspaceNode {
        name: PathBuf::from(path)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
        relative_path: PathBuf::from(path),
        is_directory: false,
        is_symlink: false,
        size: Some(4),
        modified: None,
    }
}

/// Builds the entry a directory listing produces for a name the platform
/// stores as raw bytes.
///
/// APFS and some other filesystems reject non-UTF-8 names with `EILSEQ`,
/// so the projection contract is exercised from service-shaped input there.
/// `list_dir_preserves_raw_names_when_the_filesystem_stores_them` in
/// `file::service` covers the listing side wherever the filesystem allows
/// such a name to exist.
#[cfg(unix)]
fn unsupported_file(relative: &[u8]) -> WorkspaceNode {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt as _};

    let relative_path = PathBuf::from(OsString::from_vec(relative.to_vec()));
    assert!(
        relative_path.to_str().is_none(),
        "the fixture must stay outside UTF-8"
    );
    WorkspaceNode {
        name: relative_path.to_string_lossy().into_owned(),
        relative_path,
        is_directory: false,
        is_symlink: false,
        size: Some(4),
        modified: None,
    }
}

#[test]
fn expansion_projects_loading_loaded_and_error_rows() {
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", Vec::new());
    let root_request = model.begin_root_load().unwrap();
    assert_eq!(
        model.projection().unwrap().children[0].kind,
        TreeProjectionKind::Loading
    );
    model
        .apply_loaded(&root_request, vec![directory("src"), file("README.md")])
        .unwrap();
    let src = FilesTreePath::entry("src").unwrap();
    let request = model.expand(&src).unwrap().remove(0);
    assert!(model.apply_error(&request, WorkspaceError::Missing));
    let projection = model.projection().unwrap();
    assert!(matches!(
        projection.children[0].children[0].kind,
        TreeProjectionKind::Error { .. }
    ));
}

#[test]
fn collapse_rejects_a_stale_completion_and_keeps_loaded_children_cached() {
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", Vec::new());
    let root_request = model.begin_root_load().unwrap();
    model
        .apply_loaded(&root_request, vec![directory("src")])
        .unwrap();
    let src = FilesTreePath::entry("src").unwrap();
    let first = model.expand(&src).unwrap().remove(0);
    model.collapse(&src).unwrap();
    assert!(
        model
            .apply_loaded(&first, vec![file("src/stale.rs")])
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        model.node(&src).unwrap().state,
        FileNodeState::Unloaded
    ));

    let second = model.expand(&src).unwrap().remove(0);
    model
        .apply_loaded(&second, vec![file("src/main.rs")])
        .unwrap();
    model.collapse(&src).unwrap();
    assert!(matches!(
        model.node(&src).unwrap().state,
        FileNodeState::Loaded { .. }
    ));
    assert_eq!(model.projection().unwrap().children[0].children.len(), 1);
}

#[test]
fn restored_expansion_starts_follow_up_loads() {
    let restored = WorkspaceFileId::new("src").unwrap();
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", [restored.clone()]);
    let root_request = model.begin_root_load().unwrap();
    let follow_up = model
        .apply_loaded(&root_request, vec![directory("src")])
        .unwrap();
    assert_eq!(follow_up.len(), 1);
    assert_eq!(follow_up[0].path, FilesTreePath::Entry(restored));
    assert!(model.node(&follow_up[0].path).unwrap().expanded);
}

#[test]
fn refresh_invalidates_an_inflight_listing_and_reconciles_external_changes() {
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", Vec::new());
    let root = model.begin_root_load().unwrap();
    model.apply_loaded(&root, vec![directory("src")]).unwrap();
    let src = FilesTreePath::entry("src").unwrap();
    let old_listing = model.expand(&src).unwrap().remove(0);

    let refreshed = model.refresh(&src).unwrap();
    assert_ne!(old_listing.generation, refreshed.generation);
    assert!(
        model
            .apply_loaded(&old_listing, vec![file("src/stale.rs")])
            .unwrap()
            .is_empty()
    );

    model
        .apply_loaded(&refreshed, vec![file("src/new.rs")])
        .unwrap();
    assert!(
        model
            .node(&FilesTreePath::entry("src/stale.rs").unwrap())
            .is_none()
    );
    assert!(
        model
            .node(&FilesTreePath::entry("src/new.rs").unwrap())
            .is_some()
    );

    let collapsed = model.collapse(&src);
    assert!(collapsed.is_ok());
    assert!(model.refresh(&src).is_err());
}

#[test]
fn teardown_invalidates_all_outstanding_requests() {
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", Vec::new());
    let request = model.begin_root_load().unwrap();
    model.teardown();
    assert!(
        model
            .apply_loaded(&request, vec![file("late.txt")])
            .unwrap()
            .is_empty()
    );
    assert!(model.projection().is_none());
}

#[test]
fn root_refresh_removes_obsolete_subtrees_and_tokens_never_repeat() {
    let id = workspace_id();
    let mut model = FilesTreeModel::new(id.clone(), "workspace", Vec::new());
    let root = model.begin_root_load().unwrap();
    model.apply_loaded(&root, vec![directory("src")]).unwrap();
    let src = FilesTreePath::entry("src").unwrap();
    let child = model.expand(&src).unwrap().remove(0);
    model
        .apply_loaded(&child, vec![file("src/old.rs")])
        .unwrap();
    let refresh = model.begin_root_load().unwrap();
    assert_ne!(root.generation, refresh.generation);
    assert_ne!(root.workspace_generation, refresh.workspace_generation);
    assert!(model.node(&src).is_none());
    assert!(
        model
            .node(&FilesTreePath::entry("src/old.rs").unwrap())
            .is_none()
    );
    assert!(
        model
            .apply_loaded(&child, vec![file("src/stale.rs")])
            .unwrap()
            .is_empty()
    );
    model
        .apply_loaded(&refresh, vec![file("README.md")])
        .unwrap();
    assert!(model.node(&src).is_none());
    let mut reopened = FilesTreeModel::new(id, "workspace", Vec::new());
    let again = reopened.begin_root_load().unwrap();
    assert_ne!(again.workspace_generation, refresh.workspace_generation);
    assert_ne!(again.generation, refresh.generation);
    assert!(
        reopened
            .apply_loaded(&root, vec![file("stale.rs")])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn collapsing_ancestor_invalidates_descendant_loads() {
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", Vec::new());
    let root = model.begin_root_load().unwrap();
    model.apply_loaded(&root, vec![directory("src")]).unwrap();
    let src = FilesTreePath::entry("src").unwrap();
    let src_load = model.expand(&src).unwrap().remove(0);
    model
        .apply_loaded(&src_load, vec![directory("src/nested")])
        .unwrap();
    let nested = FilesTreePath::entry("src/nested").unwrap();
    let pending = model.expand(&nested).unwrap().remove(0);
    model.collapse(&src).unwrap();
    assert!(model.node(&nested).unwrap().expanded);
    let replacement = model.expand(&src).unwrap();
    assert_eq!(replacement.len(), 2, "revalidate the reopened parent too");
    assert_eq!(replacement[0].path, src);
    assert_eq!(replacement[1].path, nested);
    assert_ne!(replacement[1].generation, pending.generation);
    assert!(
        model
            .apply_loaded(&pending, vec![file("src/nested/late.rs")])
            .unwrap()
            .is_empty()
    );
    assert!(
        model
            .node(&FilesTreePath::entry("src/nested/late.rs").unwrap())
            .is_none()
    );
    assert!(matches!(
        model.node(&nested).unwrap().state,
        FileNodeState::Loading { .. }
    ));
    model
        .apply_loaded(&replacement[1], vec![file("src/nested/fresh.rs")])
        .unwrap();
    assert!(
        model
            .node(&FilesTreePath::entry("src/nested/fresh.rs").unwrap())
            .is_some()
    );
}

#[test]
fn reopening_cached_ancestor_retries_expanded_error_descendant() {
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", Vec::new());
    let root = model.begin_root_load().unwrap();
    model.apply_loaded(&root, vec![directory("src")]).unwrap();
    let src = FilesTreePath::entry("src").unwrap();
    let src_load = model.expand(&src).unwrap().remove(0);
    model
        .apply_loaded(&src_load, vec![directory("src/nested")])
        .unwrap();
    let nested = FilesTreePath::entry("src/nested").unwrap();
    let pending = model.expand(&nested).unwrap().remove(0);
    assert!(model.apply_error(&pending, WorkspaceError::Missing));
    model.collapse(&src).unwrap();
    let replacement = model.expand(&src).unwrap();
    assert_eq!(replacement.len(), 2);
    assert_eq!(replacement[0].path, src);
    assert_eq!(replacement[1].path, nested);
    assert_ne!(replacement[1].generation, pending.generation);
}

#[test]
fn reopening_cached_ancestor_schedules_every_expanded_child() {
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", Vec::new());
    let root = model.begin_root_load().unwrap();
    model.apply_loaded(&root, vec![directory("src")]).unwrap();
    let src = FilesTreePath::entry("src").unwrap();
    let request = model.expand(&src).unwrap().remove(0);
    model
        .apply_loaded(
            &request,
            vec![directory("src/first"), directory("src/second")],
        )
        .unwrap();
    let first = FilesTreePath::entry("src/first").unwrap();
    let second = FilesTreePath::entry("src/second").unwrap();
    let old_first = model.expand(&first).unwrap().remove(0);
    let old_second = model.expand(&second).unwrap().remove(0);
    model.collapse(&src).unwrap();
    let requests = model.expand(&src).unwrap();
    assert_eq!(
        requests
            .iter()
            .map(|request| &request.path)
            .collect::<Vec<_>>(),
        vec![&src, &first, &second]
    );
    assert_ne!(requests[1].generation, old_first.generation);
    assert_ne!(requests[2].generation, old_second.generation);
}

#[cfg(unix)]
#[test]
fn unsupported_filename_keeps_valid_siblings_and_stable_status_row() {
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", Vec::new());
    let root = model.begin_root_load().unwrap();
    model
        .apply_loaded(
            &root,
            vec![file("valid.txt"), unsupported_file(b"invalid-\xff")],
        )
        .unwrap();
    let projection = model.projection().unwrap();
    assert_eq!(projection.children.len(), 2);
    assert_eq!(projection.children[0].name, "valid.txt");
    assert_eq!(projection.children[0].kind, TreeProjectionKind::File);
    assert_eq!(
        projection.children[0].path,
        FilesTreePath::entry("valid.txt").unwrap()
    );
    assert!(projection.children[1].name.is_empty());
    assert_eq!(
        projection.children[1].kind,
        TreeProjectionKind::UnsupportedFilename { count: 1 }
    );
    assert_eq!(
        projection.children[1].key,
        TreeProjectionKey::UnsupportedFilename(FilesTreePath::Root)
    );
}

#[cfg(unix)]
#[test]
fn unsupported_only_directory_remains_expandable_after_collapse() {
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", Vec::new());
    let root = model.begin_root_load().unwrap();
    model.apply_loaded(&root, vec![directory("src")]).unwrap();
    let src = FilesTreePath::entry("src").unwrap();
    let request = model.expand(&src).unwrap().remove(0);
    model
        .apply_loaded(&request, vec![unsupported_file(b"src/\xff")])
        .unwrap();
    model.collapse(&src).unwrap();
    assert_eq!(
        model.projection().unwrap().children[0].children[0].kind,
        TreeProjectionKind::Sentinel
    );
    assert_eq!(
        model.expand(&src).unwrap().len(),
        1,
        "revalidate after the unwatched interval"
    );
    assert_eq!(
        model.projection().unwrap().children[0].children[0].kind,
        TreeProjectionKind::UnsupportedFilename { count: 1 }
    );
}

#[test]
fn collapsed_watch_invalidation_reloads_lazily_and_rejects_refresh_after_collapse() {
    let mut model = FilesTreeModel::new(workspace_id(), "workspace", []);
    let root = model.begin_root_load().unwrap();
    model.apply_loaded(&root, vec![directory("src")]).unwrap();
    let src = FilesTreePath::entry("src").unwrap();
    let load = model.expand(&src).unwrap().remove(0);
    model.apply_loaded(&load, vec![file("src/old.rs")]).unwrap();
    let refresh = model.refresh(&src).unwrap();
    model.collapse(&src).unwrap();
    assert!(
        model
            .apply_loaded(&refresh, vec![file("src/stale.rs")])
            .unwrap()
            .is_empty()
    );
    assert!(model.invalidate(&["src".into()], false).is_empty());
    let fresh = model.expand(&src).unwrap().remove(0);
    model
        .apply_loaded(&fresh, vec![file("src/new.rs")])
        .unwrap();
    assert!(
        model
            .node(&FilesTreePath::entry("src/new.rs").unwrap())
            .is_some()
    );
    assert!(
        model
            .node(&FilesTreePath::entry("src/old.rs").unwrap())
            .is_none()
    );
}
