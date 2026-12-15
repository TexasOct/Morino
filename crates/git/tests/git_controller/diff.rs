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
