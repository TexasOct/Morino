use morino_api::{
    error::ErrorCode,
    git::{GitMutation, GitWorktreeCheckout},
};
use morino_git::GitCancellation;

use super::support::{Repository, controller, git};

#[test]
fn creates_lists_moves_locks_unlocks_and_removes_linked_worktrees() {
    let repo = Repository::committed();
    let controller = repo.controller();
    let path = repo.temp.path().join("linked 雪\n");
    repo.mutate(
        &controller,
        GitMutation::AddWorktree {
            path: path.clone(),
            checkout: GitWorktreeCheckout::NewBranch {
                name: "feature/one".into(),
                start_point: None,
            },
        },
    );
    let canonical = std::fs::canonicalize(&path).unwrap();
    let worktrees = controller
        .worktrees(&GitCancellation::default())
        .unwrap()
        .value;
    assert_eq!(worktrees.len(), 2);
    assert!(worktrees[0].main);
    let tree = worktrees
        .iter()
        .find(|tree| tree.path == canonical)
        .unwrap();
    assert_eq!(tree.branch.as_deref(), Some("refs/heads/feature/one"));
    assert!(!tree.detached);
    let observation = controller
        .worktree_status(&path, &GitCancellation::default())
        .unwrap();
    assert_eq!(
        observation.repository.common_directory,
        controller.repository().common_directory
    );
    assert_ne!(
        observation.repository.git_directory,
        controller.repository().git_directory
    );
    assert_eq!(observation.repository.worktree_root, canonical);
    assert_eq!(
        observation.value.head.branch.as_deref(),
        Some("feature/one")
    );
    repo.mutate(
        &controller,
        GitMutation::LockWorktree {
            path: path.clone(),
            reason: Some("keep\nfor test".into()),
        },
    );
    assert_eq!(
        controller
            .worktrees(&GitCancellation::default())
            .unwrap()
            .value[1]
            .locked
            .as_deref(),
        Some("keep\nfor test")
    );
    assert_eq!(
        controller
            .mutate(
                GitMutation::RemoveWorktree { path: path.clone() },
                &GitCancellation::default()
            )
            .unwrap_err()
            .code,
        ErrorCode::Denied
    );
    repo.mutate(
        &controller,
        GitMutation::UnlockWorktree { path: path.clone() },
    );
    let destination = repo.temp.path().join("moved");
    repo.mutate(
        &controller,
        GitMutation::MoveWorktree {
            path: path.clone(),
            destination: destination.clone(),
        },
    );
    assert!(!path.exists());
    assert!(destination.join("tracked.txt").exists());
    repo.mutate(
        &controller,
        GitMutation::RemoveWorktree {
            path: destination.clone(),
        },
    );
    assert!(!destination.exists());
    assert_eq!(
        controller
            .worktrees(&GitCancellation::default())
            .unwrap()
            .value
            .len(),
        1
    );
    // Removing a worktree does not delete its branch.
    assert!(
        controller
            .branches(&GitCancellation::default())
            .unwrap()
            .value
            .iter()
            .any(|branch| branch.reference == "refs/heads/feature/one")
    );
}

#[test]
fn detached_and_existing_branch_checkout_and_missing_worktree_metadata() {
    let repo = Repository::committed();
    let controller = repo.controller();
    repo.mutate(
        &controller,
        GitMutation::CreateBranch {
            name: "available".into(),
            start_point: None,
        },
    );
    let existing = repo.temp.path().join("existing");
    repo.mutate(
        &controller,
        GitMutation::AddWorktree {
            path: existing.clone(),
            checkout: GitWorktreeCheckout::ExistingBranch {
                name: "available".into(),
            },
        },
    );
    let detached = repo.temp.path().join("detached");
    repo.mutate(
        &controller,
        GitMutation::AddWorktree {
            path: detached.clone(),
            checkout: GitWorktreeCheckout::Detached {
                start_point: Some("HEAD".into()),
            },
        },
    );
    let status = controller
        .worktree_status(&detached, &GitCancellation::default())
        .unwrap()
        .value;
    assert!(status.head.branch.is_none());
    assert!(status.head.oid.is_some());
    assert!(
        controller
            .worktrees(&GitCancellation::default())
            .unwrap()
            .value
            .iter()
            .any(|tree| tree.detached)
    );
    std::fs::remove_dir_all(&detached).unwrap();
    let trees = controller
        .worktrees(&GitCancellation::default())
        .unwrap()
        .value;
    assert!(
        trees
            .iter()
            .any(|tree| !tree.exists && tree.prunable.is_some())
    );
    assert_eq!(
        controller
            .worktree_status(&detached, &GitCancellation::default())
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    // A failed sibling status does not break listing or another worktree.
    assert!(
        controller
            .worktree_status(&existing, &GitCancellation::default())
            .unwrap()
            .value
            .is_clean()
    );
}

#[test]
fn refuses_dirty_locked_main_bound_and_foreign_worktrees_without_force() {
    let repo = Repository::committed();
    let controller_main = repo.controller();
    let linked = repo.temp.path().join("linked");
    repo.mutate(
        &controller_main,
        GitMutation::AddWorktree {
            path: linked.clone(),
            checkout: GitWorktreeCheckout::Detached { start_point: None },
        },
    );
    std::fs::write(linked.join("untracked"), "keep").unwrap();
    let error = controller_main
        .mutate(
            GitMutation::RemoveWorktree {
                path: linked.clone(),
            },
            &GitCancellation::default(),
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Rejected);
    assert_eq!(std::fs::read(linked.join("untracked")).unwrap(), b"keep");
    assert_eq!(
        controller_main
            .mutate(
                GitMutation::RemoveWorktree {
                    path: repo.root.clone()
                },
                &GitCancellation::default()
            )
            .unwrap_err()
            .code,
        ErrorCode::Denied
    );
    let linked_controller = controller(&linked);
    assert_eq!(
        linked_controller
            .mutate(
                GitMutation::RemoveWorktree {
                    path: linked.clone()
                },
                &GitCancellation::default()
            )
            .unwrap_err()
            .code,
        ErrorCode::Busy
    );
    let foreign = Repository::committed();
    assert_eq!(
        controller_main
            .mutate(
                GitMutation::RemoveWorktree {
                    path: foreign.root.clone()
                },
                &GitCancellation::default()
            )
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    assert!(foreign.root.join("tracked.txt").exists());
}

#[test]
fn branch_management_does_not_discard_changes_or_guess_remote_branches() {
    let repo = Repository::committed();
    let controller = repo.controller();
    repo.mutate(
        &controller,
        GitMutation::CreateBranch {
            name: "feature".into(),
            start_point: Some("HEAD".into()),
        },
    );
    repo.mutate(
        &controller,
        GitMutation::SwitchBranch {
            name: "feature".into(),
        },
    );
    repo.write("tracked.txt", "feature\n");
    git(&repo.root, &["commit", "-am", "feature"]);
    repo.mutate(
        &controller,
        GitMutation::SwitchBranch {
            name: "main".into(),
        },
    );
    repo.write("tracked.txt", "local work\n");
    assert_eq!(
        controller
            .mutate(
                GitMutation::SwitchBranch {
                    name: "feature".into()
                },
                &GitCancellation::default()
            )
            .unwrap_err()
            .code,
        ErrorCode::Rejected
    );
    assert_eq!(
        std::fs::read(repo.root.join("tracked.txt")).unwrap(),
        b"local work\n"
    );
    for name in ["--force", "../bad", "HEAD", "@{-1}"] {
        assert_eq!(
            controller
                .mutate(
                    GitMutation::SwitchBranch { name: name.into() },
                    &GitCancellation::default()
                )
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
}
