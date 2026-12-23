//! Repository presence, creation and index-only commits. Absence is the
//! ordinary state here: every case starts from a directory without `.git`.
use std::{ffi::OsString, fs::Permissions, os::unix::fs::PermissionsExt, path::Path};

use octarium_api::{
    ErrorCode,
    git::{
        GitIdentity, GitInitRequest, GitMutation, GitProbe, GitRepositoryState, GitTool,
        GitUnusable,
    },
};
use octarium_git::{GitCancellation, GitController, GitOptions};

use super::support::{Repository, git, key, path};

fn probe(root: &Path) -> GitProbe {
    GitController::probe(root, GitOptions::default(), &GitCancellation::default()).unwrap()
}

fn probe_with(root: &Path, options: GitOptions) -> GitProbe {
    GitController::probe(root, options, &GitCancellation::default()).unwrap()
}

fn init(root: &Path, branch: &str, identity: Option<GitIdentity>) -> GitController {
    GitController::init(
        key(),
        root,
        GitInitRequest {
            initial_branch: branch.to_owned(),
            identity,
        },
        GitOptions::default(),
        &GitCancellation::default(),
    )
    .unwrap()
}

fn empty_directory() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn absent_root_is_a_state_not_a_failure() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let probe = probe(&root);
    match probe.state {
        Some(GitRepositoryState::Absent { root: reported }) => assert_eq!(reported, root),
        other => panic!("expected absence, got {other:?}"),
    }
    assert!(matches!(probe.tool, GitTool::Available { .. }));
    assert!(!probe.default_branch.is_empty());
    assert!(
        !root.join(".git").exists(),
        "a probe must not create a repository"
    );
}

#[test]
fn existing_repository_is_reported_with_its_worktree() {
    let repo = Repository::new();
    let probe = probe(&repo.root);
    match probe.state {
        Some(GitRepositoryState::Repository(repository)) => {
            assert_eq!(repository.workspace_root, repo.root);
            assert_eq!(repository.worktree_root, repo.root);
        }
        other => panic!("expected a repository, got {other:?}"),
    }
}

#[test]
fn bare_repository_is_unusable_rather_than_absent() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    git(&root, &["init", "--bare"]);
    match probe(&root).state {
        Some(GitRepositoryState::Unusable {
            reason: GitUnusable::BareRepository,
            ..
        }) => {}
        other => panic!("expected a bare repository, got {other:?}"),
    }
}

#[test]
fn damaged_git_entry_is_unusable_and_never_initialized_over() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    std::fs::write(root.join(".git"), "gitdir: /nonexistent/worktree\n").unwrap();
    match probe(&root).state {
        Some(GitRepositoryState::Unusable {
            reason: GitUnusable::Metadata,
            ..
        }) => {}
        other => panic!("expected damaged metadata, got {other:?}"),
    }
    let error = GitController::init(
        key(),
        &root,
        GitInitRequest {
            initial_branch: "main".into(),
            identity: None,
        },
        GitOptions::default(),
        &GitCancellation::default(),
    )
    .err()
    .expect("init must refuse an existing .git entry");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        std::fs::read_to_string(root.join(".git")).unwrap(),
        "gitdir: /nonexistent/worktree\n",
        "the existing entry must be preserved byte for byte"
    );
}

#[test]
fn missing_tool_is_reported_without_a_repository_state() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let probe = probe_with(
        &root,
        GitOptions {
            executable: OsString::from("/nonexistent/octarium-git-probe"),
            ..GitOptions::default()
        },
    );
    assert_eq!(probe.tool, GitTool::Missing);
    assert_eq!(probe.state, None);
}

#[test]
fn outdated_tool_is_reported_with_its_requirement() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let fake = root.join("git");
    std::fs::write(
        &fake,
        "#!/bin/sh\ncase \"$*\" in\n  *--no-lazy-fetch*) echo 'unknown option' >&2; exit 129;;\nesac\necho 'git version 2.20.1'\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake, Permissions::from_mode(0o755)).unwrap();
    let probe = probe_with(
        &root,
        GitOptions {
            executable: fake.into_os_string(),
            ..GitOptions::default()
        },
    );
    match probe.tool {
        GitTool::TooOld {
            version,
            requirement,
        } => {
            assert_eq!(version, "2.20.1");
            assert!(requirement.contains("2.45"));
        }
        other => panic!("expected an outdated tool, got {other:?}"),
    }
    assert_eq!(probe.state, None);
}

#[test]
fn init_creates_the_repository_on_the_requested_branch() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let controller = init(
        &root,
        "trunk",
        Some(GitIdentity {
            name: "Onboarding Test".into(),
            email: "onboarding@example.invalid".into(),
        }),
    );
    assert_eq!(controller.repository().worktree_root, root);
    assert!(root.join(".git").is_dir());
    let symbolic = String::from_utf8(git(&root, &["symbolic-ref", "HEAD"])).unwrap();
    assert_eq!(symbolic.trim_end(), "refs/heads/trunk");
    // Identity is repository-local, so a bare `git` in this checkout works.
    let name = String::from_utf8(git(&root, &["config", "--local", "--get", "user.name"])).unwrap();
    assert_eq!(name.trim_end(), "Onboarding Test");
}

#[test]
fn init_never_creates_a_nested_repository() {
    let repo = Repository::new();
    let nested = repo.root.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let error = GitController::init(
        key(),
        &nested,
        GitInitRequest {
            initial_branch: "main".into(),
            identity: None,
        },
        GitOptions::default(),
        &GitCancellation::default(),
    )
    .err()
    .expect("a root inside an existing worktree must be refused");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(!nested.join(".git").exists());
}

#[test]
fn init_rejects_an_invalid_branch_name() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    for branch in ["", "-b", "two words", "a..b"] {
        let error = GitController::init(
            key(),
            &root,
            GitInitRequest {
                initial_branch: branch.into(),
                identity: None,
            },
            GitOptions::default(),
            &GitCancellation::default(),
        )
        .err()
        .unwrap_or_else(|| panic!("branch {branch:?} must be refused"));
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
}

#[test]
fn commit_takes_only_the_index_and_ignores_hooks() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let controller = init(&root, "main", None);
    std::fs::write(root.join("staged.txt"), "staged\n").unwrap();
    std::fs::write(root.join("loose.txt"), "loose\n").unwrap();
    let cancel = GitCancellation::default();
    controller
        .mutate(
            GitMutation::Stage {
                paths: vec![path("staged.txt")],
            },
            &cancel,
        )
        .unwrap();
    // A hook that always fails must not run: the controller isolates hooks.
    let hooks = root.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    std::fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&hook, Permissions::from_mode(0o755)).unwrap();

    controller
        .mutate(
            GitMutation::Commit {
                message: "first commit".into(),
            },
            &cancel,
        )
        .unwrap();

    let subject = String::from_utf8(git(&root, &["log", "-1", "--format=%s"])).unwrap();
    assert_eq!(subject.trim_end(), "first commit");
    let tracked = String::from_utf8(git(&root, &["ls-files"])).unwrap();
    assert_eq!(
        tracked.trim_end(),
        "staged.txt",
        "commit must not stage unrelated files"
    );
    let status = controller.status(&cancel).unwrap();
    assert!(status.value.paths.iter().any(|entry| {
        entry.path == path("loose.txt") && entry.worktree == octarium_api::git::GitChange::Untracked
    }));
}

#[test]
fn commit_refuses_an_empty_index_and_blank_message() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let controller = init(&root, "main", None);
    let cancel = GitCancellation::default();
    let empty = controller
        .mutate(
            GitMutation::Commit {
                message: "nothing".into(),
            },
            &cancel,
        )
        .err()
        .unwrap();
    assert_eq!(empty.code, ErrorCode::Rejected);

    std::fs::write(root.join("file.txt"), "text\n").unwrap();
    controller
        .mutate(
            GitMutation::Stage {
                paths: vec![path("file.txt")],
            },
            &cancel,
        )
        .unwrap();
    for message in ["", "   ", "\n\n"] {
        let error = controller
            .mutate(
                GitMutation::Commit {
                    message: message.into(),
                },
                &cancel,
            )
            .err()
            .unwrap();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
    // The staged change is untouched by the refusals above.
    let status = controller.status(&cancel).unwrap();
    assert!(
        status
            .value
            .paths
            .iter()
            .any(|entry| entry.path == path("file.txt")
                && entry.index == octarium_api::git::GitChange::Added)
    );
}

#[test]
fn probe_reports_what_init_created() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let controller = init(
        &root,
        "main",
        Some(GitIdentity {
            name: "Probe Test".into(),
            email: "probe@example.invalid".into(),
        }),
    );
    assert_eq!(controller.repository().workspace_root, root);
    let probe = probe(&root);
    assert!(matches!(
        probe.state,
        Some(GitRepositoryState::Repository(_))
    ));
    match probe.identity {
        Some(identity) => {
            assert_eq!(identity.name, "Probe Test");
            assert_eq!(identity.email, "probe@example.invalid");
        }
        None => panic!("repository-local identity must be observable"),
    }
}

#[test]
fn remote_is_added_without_fetching_and_never_rewritten() {
    let temp = empty_directory();
    let root = std::fs::canonicalize(temp.path()).unwrap();
    let controller = init(&root, "main", None);
    let cancel = GitCancellation::default();
    controller
        .mutate(
            GitMutation::AddRemote {
                name: "origin".into(),
                url: "https://example.invalid/repo.git".into(),
            },
            &cancel,
        )
        .unwrap();
    let remotes = controller.remotes(&cancel).unwrap().value;
    assert_eq!(remotes.len(), 1);
    assert_eq!(remotes[0].name, "origin");
    // The same name is refused instead of rewriting the destination.
    let refused = controller
        .mutate(
            GitMutation::AddRemote {
                name: "origin".into(),
                url: "https://elsewhere.invalid/repo.git".into(),
            },
            &cancel,
        )
        .expect_err("an existing remote name is refused");
    assert!(matches!(
        refused.code,
        ErrorCode::Rejected | ErrorCode::Conflict
    ));
    assert_eq!(
        controller.remotes(&cancel).unwrap().value[0].fetch_urls,
        vec!["https://example.invalid/repo.git".to_owned()]
    );
    // Names and URLs are validated locally, before Git runs.
    for (name, url) in [("-x", "https://a.invalid/r"), ("origin", ""), ("a b", "u")] {
        let error = controller
            .mutate(
                GitMutation::AddRemote {
                    name: name.into(),
                    url: url.into(),
                },
                &cancel,
            )
            .expect_err("invalid remote input is refused");
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
}
