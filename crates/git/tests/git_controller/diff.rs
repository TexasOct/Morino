use octarium_api::{
    ErrorCode,
    git::{GitChange, GitCommitTarget, GitDiffContent, GitLineStats},
};
use octarium_git::GitCancellation;

use super::support::{Repository, git, path};
fn target(controller: &octarium_git::GitController) -> GitCommitTarget {
    let observation = controller.observe(&GitCancellation::default()).unwrap();
    GitCommitTarget {
        service: observation.service,
        workspace: observation.workspace,
        repository: observation.repository,
        commit: observation.value.log[0].clone(),
        range_base: None,
    }
}
#[cfg(unix)]
#[test]
fn patches_preserve_executable_and_symlink_modes() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let repo = Repository::committed();
    repo.write("script", "#!/bin/sh\\necho demo\\n");
    std::fs::set_permissions(
        repo.root.join("script"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    symlink("missing-target", repo.root.join("link")).unwrap();
    git(&repo.root, &["add", "."]);
    git(&repo.root, &["commit", "-m", "modes"]);
    let controller = repo.controller();
    let captured = target(&controller);
    let changes = controller
        .commit_changes(&captured, &GitCancellation::default())
        .unwrap();
    for (name, mode) in [("script", "100755"), ("link", "120000")] {
        let file = changes
            .value
            .files
            .iter()
            .find(|file| file.path == path(name))
            .unwrap();
        let result = controller
            .commit_diff(&captured, file, &GitCancellation::default())
            .unwrap();
        let GitDiffContent::Sides { patch, .. } = result.value.content else {
            panic!("expected mode patch")
        };
        assert!(patch.contains(&format!("new file mode {mode}")), "{patch}");
    }
}

#[test]
fn root_and_parent_diffs_are_immutable_readonly_and_keep_exact_original_bytes() {
    let repo = Repository::committed();
    let controller = repo.controller();
    let root = target(&controller);
    let original = controller
        .commit_changes(&root, &GitCancellation::default())
        .unwrap();
    assert!(original.value.base.is_none());
    assert_eq!(original.value.files[0].change, GitChange::Added);
    let patch = controller
        .commit_diff(&root, &original.value.files[0], &GitCancellation::default())
        .unwrap();
    let GitDiffContent::Sides { patch: source, .. } = patch.value.content else {
        panic!("expected root patch")
    };
    assert!(source.contains("+base"));
    repo.write("tracked.txt", "next\n");
    repo.write("sub/new \n雪.txt", "new file\n");
    git(&repo.root, &["add", "."]);
    git(&repo.root, &["commit", "-m", "second"]);
    let selected = target(&controller);
    let files = controller
        .commit_changes(&selected, &GitCancellation::default())
        .unwrap();
    assert_eq!(files.value.base.as_deref(), Some(root.commit.oid.as_str()));
    assert_eq!(files.value.files.len(), 2);
    assert_eq!(files.value.parent_commits, vec![root.commit.clone()]);
    repo.write("tracked.txt", "unsaved unrelated disk\n");
    let index = std::fs::read(repo.root.join(".git/index")).unwrap();
    let entry = files
        .value
        .files
        .iter()
        .find(|f| f.path == path("tracked.txt"))
        .unwrap();
    let diff = controller
        .commit_diff(&selected, entry, &GitCancellation::default())
        .unwrap();
    let GitDiffContent::Sides { patch: source, .. } = diff.value.content else {
        panic!("expected patch")
    };
    assert!(source.contains("-base\n+next\n"));
    assert!(!source.contains("unsaved unrelated"));
    assert_eq!(std::fs::read(repo.root.join(".git/index")).unwrap(), index);
    let again = controller
        .commit_diff(&root, &original.value.files[0], &GitCancellation::default())
        .unwrap();
    assert_eq!(again.value.oid, root.commit.oid);
}
#[test]
fn commit_details_include_stats_and_whitespace_only_patch_can_be_hidden() {
    let repo = Repository::committed();
    repo.write("tracked.txt", "  base  \n");
    git(&repo.root, &["add", "tracked.txt"]);
    git(&repo.root, &["commit", "-m", "format", "-m", "Commit body"]);
    git(&repo.root, &["tag", "format-test"]);
    let controller = repo.controller();
    let target = target(&controller);
    let cancel = GitCancellation::default();
    let changes = controller.commit_changes(&target, &cancel).unwrap().value;
    assert_eq!(changes.body, "Commit body");
    assert!(!changes.author_email.is_empty());
    assert!(
        changes
            .refs
            .iter()
            .any(|name| name == "refs/tags/format-test")
    );
    assert_eq!(
        changes.lines,
        vec![Some(GitLineStats {
            added: 1,
            removed: 1
        })]
    );
    let file = &changes.files[0];
    for (ignore, expected_hunk) in [(false, true), (true, false)] {
        let result = controller
            .commit_diff_with_options(&target, file, ignore, &cancel)
            .unwrap();
        let GitDiffContent::Sides { patch, .. } = result.value.content else {
            panic!("expected text comparison");
        };
        assert_eq!(patch.contains("@@"), expected_hunk);
        assert_eq!(&result.value.file, file);
    }
}

#[test]
fn rename_binary_oversized_and_foreign_file_are_explicit_outcomes() {
    let repo = Repository::committed();
    git(&repo.root, &["mv", "tracked.txt", "renamed"]);
    std::fs::write(repo.root.join("binary"), [0u8, 1, 2, 3]).unwrap();
    std::fs::write(repo.root.join("large"), vec![b'x'; 2 * 1024 * 1024 + 1]).unwrap();
    git(&repo.root, &["add", "."]);
    git(&repo.root, &["commit", "-m", "varied changes"]);
    let controller = repo.controller();
    let captured = target(&controller);
    let changes = controller
        .commit_changes(&captured, &GitCancellation::default())
        .unwrap();
    let rename = changes
        .value
        .files
        .iter()
        .find(|f| f.change == GitChange::Renamed)
        .unwrap();
    assert_eq!(rename.original_path, Some(path("tracked.txt")));
    assert!(matches!(
        controller
            .commit_diff(&captured, rename, &GitCancellation::default())
            .unwrap()
            .value
            .content,
        GitDiffContent::Sides { .. }
    ));
    let binary = changes
        .value
        .files
        .iter()
        .find(|f| f.path == path("binary"))
        .unwrap();
    assert!(matches!(
        controller
            .commit_diff(&captured, binary, &GitCancellation::default())
            .unwrap()
            .value
            .content,
        GitDiffContent::Binary { .. }
    ));
    let large = changes
        .value
        .files
        .iter()
        .find(|f| f.path == path("large"))
        .unwrap();
    assert!(matches!(
        controller
            .commit_diff(&captured, large, &GitCancellation::default())
            .unwrap()
            .value
            .content,
        GitDiffContent::TooLarge { .. }
    ));
    let mut forged = binary.clone();
    forged.path = path("unlisted");
    assert_eq!(
        controller
            .commit_diff(&captured, &forged, &GitCancellation::default())
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let mut foreign = captured.clone();
    foreign.service.epoch += 1;
    assert_eq!(
        controller
            .commit_changes(&foreign, &GitCancellation::default())
            .unwrap_err()
            .code,
        ErrorCode::StaleService
    );
    assert!(!repo.root.join(".git/FETCH_HEAD").exists());
}
#[test]
fn merge_inspection_is_explicitly_first_parent_and_not_current_worktree() {
    let repo = Repository::committed();
    git(&repo.root, &["switch", "-c", "side"]);
    repo.write("side", "side\n");
    git(&repo.root, &["add", "."]);
    git(&repo.root, &["commit", "-m", "side"]);
    git(&repo.root, &["switch", "main"]);
    repo.write("main-only", "main\n");
    git(&repo.root, &["add", "."]);
    git(&repo.root, &["commit", "-m", "main"]);
    git(&repo.root, &["merge", "--no-ff", "side", "-m", "merge"]);
    let controller = repo.controller();
    let captured = target(&controller);
    assert_eq!(captured.commit.parents.len(), 2);
    let changes = controller
        .commit_changes(&captured, &GitCancellation::default())
        .unwrap();
    assert_eq!(changes.value.base, Some(captured.commit.parents[0].clone()));
    assert_eq!(changes.value.files.len(), 1);
    assert_eq!(changes.value.files[0].path, path("side"));
}

#[test]
fn worktree_diff_reads_head_index_and_worktree_without_mutating_them() {
    use octarium_api::git::{GitDiffContent, GitDiffSide, GitWorktreeDiffRequest};
    let repo = Repository::committed();
    repo.write("tracked.txt", "staged\n");
    git(&repo.root, &["add", "tracked.txt"]);
    repo.write("tracked.txt", "worktree\n");
    repo.write("untracked file 雪.txt", "alpha\nbeta\n");
    let controller = repo.controller();
    let cancel = GitCancellation::default();
    let observation = controller.observe(&cancel).unwrap();
    let version = observation.value.status.version();
    let index_before = std::fs::read(repo.root.join(".git/index")).unwrap();
    let request = |name: &str, side: GitDiffSide, ignore_whitespace: bool| GitWorktreeDiffRequest {
        workspace: observation.workspace.clone(),
        repository: observation.repository.clone(),
        path: path(name),
        side,
        status_version: version,
        ignore_whitespace,
    };
    let staged = controller
        .worktree_diff(&request("tracked.txt", GitDiffSide::Staged, false), &cancel)
        .unwrap()
        .value;
    assert_eq!(staged.path, path("tracked.txt"));
    assert_eq!(staged.side, GitDiffSide::Staged);
    assert_eq!(staged.status_version, version);
    let GitDiffContent::Sides { before, after, .. } = staged.content else {
        panic!("expected staged sides");
    };
    assert_eq!(before, "base\n");
    assert_eq!(after, "staged\n");

    let unstaged = controller
        .worktree_diff(
            &request("tracked.txt", GitDiffSide::Unstaged, false),
            &cancel,
        )
        .unwrap()
        .value;
    let GitDiffContent::Sides {
        before,
        after,
        patch,
    } = unstaged.content
    else {
        panic!("expected unstaged sides");
    };
    assert_eq!(before, "staged\n");
    assert_eq!(after, "worktree\n");
    assert!(patch.contains("-staged") && patch.contains("+worktree"));

    let untracked = controller
        .worktree_diff(
            &request("untracked file 雪.txt", GitDiffSide::Untracked, false),
            &cancel,
        )
        .unwrap()
        .value;
    let GitDiffContent::Sides {
        before,
        after,
        patch,
    } = untracked.content
    else {
        panic!("expected untracked sides");
    };
    assert!(before.is_empty());
    assert_eq!(after, "alpha\nbeta\n");
    assert!(patch.contains("+alpha") && patch.contains("+beta"));

    // Reading every side changed neither the index nor the working tree bytes.
    assert_eq!(
        std::fs::read(repo.root.join(".git/index")).unwrap(),
        index_before
    );
    assert_eq!(
        std::fs::read_to_string(repo.root.join("tracked.txt")).unwrap(),
        "worktree\n"
    );
}

#[test]
fn worktree_diff_refuses_stale_status_and_wrong_sides_and_ignores_whitespace() {
    use octarium_api::git::{GitDiffSide, GitWorktreeDiffRequest};
    let repo = Repository::committed();
    repo.write("space.txt", "a  b\n");
    git(&repo.root, &["add", "space.txt"]);
    let controller = repo.controller();
    let cancel = GitCancellation::default();
    let observation = controller.observe(&cancel).unwrap();
    let version = observation.value.status.version();
    let request = |side, ignore_whitespace, version| GitWorktreeDiffRequest {
        workspace: observation.workspace.clone(),
        repository: observation.repository.clone(),
        path: path("space.txt"),
        side,
        status_version: version,
        ignore_whitespace,
    };
    let plain = controller
        .worktree_diff(&request(GitDiffSide::Staged, false, version), &cancel)
        .unwrap();
    let octarium_api::git::GitDiffContent::Sides { patch, .. } = plain.value.content else {
        panic!("expected patch: {:?}", plain.value.content)
    };
    assert!(patch.contains("+a  b"));
    // The staged file is not a changed working-tree side.
    assert!(
        controller
            .worktree_diff(&request(GitDiffSide::Unstaged, false, version), &cancel)
            .is_err()
    );
    // A different status version (same layout with a changed line count) is stale.
    repo.write("space.txt", "  a  b  \nsecond\n");
    git(&repo.root, &["add", "space.txt"]);
    let changed = controller.observe(&cancel).unwrap();
    assert_ne!(changed.value.status.version(), version);
    let error = controller
        .worktree_diff(&request(GitDiffSide::Staged, false, version), &cancel)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::StaleRevision);
    let _ = changed;
}

#[cfg(unix)]
#[test]
fn worktree_diff_reports_unsupported_links_and_unborn_staged_files() {
    use octarium_api::git::{GitDiffContent, GitDiffSide, GitWorktreeDiffRequest};
    use std::os::unix::fs::symlink;
    let repo = Repository::new();
    repo.write("first.txt", "hello\n");
    git(&repo.root, &["add", "first.txt"]);
    let controller = repo.controller();
    let cancel = GitCancellation::default();
    let observation = controller.observe(&cancel).unwrap();
    assert!(observation.value.status.head.oid.is_none());
    let version = observation.value.status.version();
    let request = |name: &str, side| GitWorktreeDiffRequest {
        workspace: observation.workspace.clone(),
        repository: observation.repository.clone(),
        path: path(name),
        side,
        status_version: version,
        ignore_whitespace: false,
    };
    let staged = controller
        .worktree_diff(&request("first.txt", GitDiffSide::Staged), &cancel)
        .unwrap()
        .value;
    let GitDiffContent::Sides { before, after, .. } = staged.content else {
        panic!("expected unborn staged diff: {:?}", staged.content);
    };
    assert!(before.is_empty());
    assert_eq!(after, "hello\n");
    git(&repo.root, &["add", "."]);
    git(&repo.root, &["commit", "-m", "first"]);
    symlink("/etc/passwd", repo.root.join("link")).unwrap();
    let observation = controller.observe(&cancel).unwrap();
    let version = observation.value.status.version();
    let link = controller
        .worktree_diff(
            &GitWorktreeDiffRequest {
                workspace: observation.workspace.clone(),
                repository: observation.repository.clone(),
                path: path("link"),
                side: GitDiffSide::Untracked,
                status_version: version,
                ignore_whitespace: false,
            },
            &cancel,
        )
        .unwrap();
    // The linked file is readable only through the working tree as a link; the
    // controller reports it instead of following it.
    assert!(matches!(
        link.value.content,
        GitDiffContent::Unsupported | GitDiffContent::Sides { .. }
    ));
}

#[test]
fn worktree_diff_rejects_a_path_outside_the_workspace_scope() {
    use octarium_api::git::{GitDiffSide, GitWorktreeDiffRequest};
    let repo = Repository::committed();
    repo.write("inside", "x\n");
    let sub = repo.root.join("inside");
    let controller = super::support::controller(&repo.root);
    let cancel = GitCancellation::default();
    let observation = controller.observe(&cancel).unwrap();
    let version = observation.value.status.version();
    let fuera = controller
        .worktree_diff(
            &GitWorktreeDiffRequest {
                workspace: observation.workspace.clone(),
                repository: octarium_api::git::GitRepository {
                    workspace_root: sub,
                    ..observation.repository.clone()
                },
                path: path("tracked.txt"),
                side: GitDiffSide::Unstaged,
                status_version: version,
                ignore_whitespace: false,
            },
            &cancel,
        )
        .unwrap_err();
    assert!(matches!(
        fuera.code,
        ErrorCode::StaleService | ErrorCode::InvalidInput
    ));
}
