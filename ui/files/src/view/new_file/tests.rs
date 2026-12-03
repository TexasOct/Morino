use std::time::Duration;

use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::workspace::WorkspaceId;

use super::*;
use crate::FilesTreePath;

fn scope() -> FilesScope {
    FilesScope {
        workspace: WorkspaceKey {
            backend: BackendId::parse("file-create").unwrap(),
            workspace: WorkspaceId::parse("workspace").unwrap(),
        },
        request: 4,
        incarnation: 2,
    }
}

#[test]
fn new_file_validation_preserves_the_exact_name() {
    for invalid in ["", ".", "..", "a/b", "a\\b", "a\nb"] {
        assert!(!can_confirm(true, false, invalid), "{invalid:?}");
    }
    assert!(can_confirm(true, false, " spaced 🐙.rs "));
    assert!(can_confirm(true, false, &"a".repeat(255)));
    assert!(!can_confirm(true, false, &"é".repeat(128)));
    assert!(!can_confirm(true, true, "valid.txt"));
    assert!(!can_confirm(false, false, "valid.txt"));
    let ready_until = Instant::now() + Duration::from_secs(5);
    assert!(can_edit(false, Some(ready_until)));
    assert!(!can_edit(true, Some(ready_until)));
    assert!(!can_edit(false, Some(Instant::now())));
}

#[test]
fn completion_refreshes_the_captured_parent_once() {
    let scope = scope();
    let parent = TreeProjectionKey::Node(FilesTreePath::entry("captured/parent").unwrap());
    let refresh = RefreshCreatedDirectory::new(scope.clone(), parent.clone());
    refresh.after_completion(
        false,
        |_| panic!("no completion"),
        |_| panic!("no completion"),
    );
    let mut issued = Vec::new();
    refresh.after_completion(
        true,
        |captured| captured == &scope,
        |intent| issued.push(intent),
    );
    refresh.after_completion(
        true,
        |_| panic!("already spent"),
        |_| panic!("already spent"),
    );
    assert_eq!(issued.len(), 1);
    assert_eq!(issued[0].scope, scope);
    assert_eq!(issued[0].key, parent);
    assert!(matches!(issued[0].action, FilesAction::Refresh));
}

#[test]
fn stale_completion_cannot_refresh_after_returning_to_the_directory() {
    let refresh =
        RefreshCreatedDirectory::new(scope(), TreeProjectionKey::Node(FilesTreePath::Root));
    refresh.after_completion(true, |_| false, |_| panic!("stale scope"));
    refresh.after_completion(
        true,
        |_| true,
        |_| panic!("completion was already consumed"),
    );
}
