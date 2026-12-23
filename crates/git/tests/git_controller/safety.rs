use std::{
    path::{Path, PathBuf},
    process::Command,
};

use octarium_api::{
    error::ErrorCode,
    git::{GitMutation, GitWorktreeCheckout},
};
use octarium_git::GitCancellation;

use super::support::{Repository, controller, git, path};

#[test]
fn local_upstream_counts_are_reported_without_network_access() {
    let repo = Repository::committed();
    let oid = String::from_utf8(git(&repo.root, &["rev-parse", "HEAD"])).unwrap();
    git(
        &repo.root,
        &["update-ref", "refs/remotes/origin/main", oid.trim()],
    );
    git(
        &repo.root,
        &[
            "config",
            "remote.origin.url",
            "https://never-contact.invalid/repo",
        ],
    );
    git(
        &repo.root,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/origin/*",
        ],
    );
    git(&repo.root, &["config", "branch.main.remote", "origin"]);
    git(
        &repo.root,
        &["config", "branch.main.merge", "refs/heads/main"],
    );
    repo.write("tracked.txt", "local commit\n");
    git(&repo.root, &["commit", "-am", "ahead"]);
    let snapshot = repo
        .controller()
        .observe(&GitCancellation::default())
        .unwrap()
        .value;
    assert_eq!(
        snapshot.status.head.upstream.as_deref(),
        Some("origin/main")
    );
    assert_eq!(snapshot.status.head.ahead, Some(1));
    assert_eq!(snapshot.status.head.behind, Some(0));
    assert!(
        snapshot
            .branches
            .iter()
            .any(|branch| branch.remote && branch.reference == "refs/remotes/origin/main")
    );
    assert!(!repo.root.join(".git/FETCH_HEAD").exists());
}

#[test]
fn rename_crossing_a_subtree_cannot_mutate_its_outside_half() {
    let repo = Repository::committed();
    std::fs::create_dir(repo.root.join("sub")).unwrap();
    git(&repo.root, &["mv", "tracked.txt", "sub/moved"]);
    let controller = controller(&repo.root.join("sub"));
    let before = std::fs::read(repo.root.join(".git/index")).unwrap();
    for mutation in [
        GitMutation::Stage {
            paths: vec![path("sub/moved")],
        },
        GitMutation::Unstage {
            paths: vec![path("sub/moved")],
        },
    ] {
        assert_eq!(
            controller
                .mutate(mutation, &GitCancellation::default())
                .unwrap_err()
                .code,
            ErrorCode::Denied
        );
    }
    assert_eq!(std::fs::read(repo.root.join(".git/index")).unwrap(), before);
    assert_eq!(git(&repo.root, &["show", ":sub/moved"]), b"base\n");
}

#[test]
fn selecting_a_recreated_rename_source_stages_that_file_not_the_rename_target() {
    let repo = Repository::committed();
    git(&repo.root, &["mv", "tracked.txt", "renamed"]);
    repo.write("tracked.txt", "recreated source\n");
    repo.write("renamed", "unselected target edit\n");
    let controller = repo.controller();
    repo.mutate(
        &controller,
        GitMutation::Stage {
            paths: vec![path("tracked.txt")],
        },
    );
    assert_eq!(
        git(&repo.root, &["show", ":tracked.txt"]),
        b"recreated source\n"
    );
    assert_eq!(git(&repo.root, &["show", ":renamed"]), b"base\n");
}

#[test]
fn selecting_a_deleted_file_replaced_by_a_directory_does_not_stage_children() {
    let repo = Repository::committed();
    std::fs::remove_file(repo.root.join("tracked.txt")).unwrap();
    repo.write("tracked.txt/child-one", "one");
    repo.write("tracked.txt/child-two", "two");
    let controller = repo.controller();
    // A directory prefix would recursively stage unselected files. Require
    // callers to select the child paths explicitly instead.
    assert!(
        controller
            .mutate(
                GitMutation::Stage {
                    paths: vec![path("tracked.txt")]
                },
                &GitCancellation::default()
            )
            .is_err()
    );
    assert_eq!(git(&repo.root, &["ls-files", "-z"]), b"tracked.txt\0");
    assert_eq!(
        std::fs::read(repo.root.join("tracked.txt/child-one")).unwrap(),
        b"one"
    );
}

#[test]
fn worktree_destination_must_be_new_and_branch_names_cannot_inject_flags() {
    let repo = Repository::committed();
    let controller = repo.controller();
    let before = git(&repo.root, &["show-ref"]);
    for path in [
        repo.root.clone(),
        PathBuf::from("relative"),
        repo.temp.path().join("../escape"),
    ] {
        assert!(
            controller
                .mutate(
                    GitMutation::AddWorktree {
                        path,
                        checkout: GitWorktreeCheckout::Detached { start_point: None },
                    },
                    &GitCancellation::default()
                )
                .is_err()
        );
    }
    for name in ["--force", "x\0y", "../x", "a b"] {
        assert!(
            controller
                .mutate(
                    GitMutation::CreateBranch {
                        name: name.into(),
                        start_point: None
                    },
                    &GitCancellation::default()
                )
                .is_err()
        );
    }
    assert_eq!(git(&repo.root, &["show-ref"]), before);
}

#[cfg(unix)]
fn executable(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(unix)]
#[test]
fn successful_stage_terminates_filter_helpers_that_closed_their_pipes() {
    let repo = Repository::committed();
    let pid_file = repo.temp.path().join("helper-pid");
    let filter = repo.temp.path().join("clean-filter");
    executable(
        &filter,
        &format!(
            "sleep 30 </dev/null >/dev/null 2>&1 &\nprintf '%s' \"$!\" > '{}'\ncat",
            pid_file.display()
        ),
    );
    git(
        &repo.root,
        &["config", "filter.control.clean", filter.to_str().unwrap()],
    );
    repo.write(".gitattributes", "filtered filter=control\n");
    repo.write("filtered", "stage bytes\n");
    let controller = repo.controller();
    repo.mutate(
        &controller,
        GitMutation::Stage {
            paths: vec![path("filtered")],
        },
    );
    let pid: i32 = std::fs::read_to_string(&pid_file).unwrap().parse().unwrap();
    let state = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&state.stdout);
    // Orphans can briefly remain zombies until the OS reaper observes them.
    let stopped = state.trim().is_empty() || state.trim().starts_with('Z');
    if !stopped {
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
    assert!(stopped, "filter helper still running: {state}");
    assert_eq!(git(&repo.root, &["show", ":filtered"]), b"stage bytes\n");
}

#[cfg(unix)]
#[test]
fn observations_disable_hooks_and_mutations_cannot_delete_outside_symlinks() {
    use std::os::unix::fs::symlink;
    let repo = Repository::committed();
    let marker = repo.temp.path().join("hook-ran");
    let body = format!("printf ran > '{}'", marker.display());
    let monitor = repo.temp.path().join("monitor");
    executable(&monitor, &body);
    git(
        &repo.root,
        &["config", "core.fsmonitor", monitor.to_str().unwrap()],
    );
    executable(&repo.root.join(".git/hooks/post-checkout"), &body);
    let controller = repo.controller();
    controller.status(&GitCancellation::default()).unwrap();
    repo.mutate(
        &controller,
        GitMutation::CreateBranch {
            name: "next".into(),
            start_point: None,
        },
    );
    repo.mutate(
        &controller,
        GitMutation::SwitchBranch {
            name: "next".into(),
        },
    );
    assert!(!marker.exists());
    let outside = repo.temp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("keep"), "outside").unwrap();
    symlink(&outside, repo.root.join("link")).unwrap();
    assert!(
        controller
            .mutate(
                GitMutation::Stage {
                    paths: vec![path("link/keep")]
                },
                &GitCancellation::default()
            )
            .is_err()
    );
    // The symlink itself remains a valid Git entry.
    repo.mutate(
        &controller,
        GitMutation::Stage {
            paths: vec![path("link")],
        },
    );
    assert_eq!(std::fs::read(outside.join("keep")).unwrap(), b"outside");
}

#[cfg(unix)]
#[test]
fn raw_filename_roundtrips_when_the_filesystem_supports_it() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let repo = Repository::committed();
    let name = b"raw-\xff\n";
    let target = repo.root.join(OsStr::from_bytes(name));
    if let Err(error) = std::fs::write(&target, "raw") {
        // APFS can refuse non-UTF-8 names; parsing is tested independently.
        eprintln!("raw filename filesystem capability unavailable: {error}");
        return;
    }
    let controller = repo.controller();
    let path = octarium_api::git::GitPath::new(name.to_vec()).unwrap();
    assert!(
        controller
            .status(&GitCancellation::default())
            .unwrap()
            .value
            .paths
            .iter()
            .any(|entry| entry.path == path)
    );
    repo.mutate(
        &controller,
        GitMutation::Stage {
            paths: vec![path.clone()],
        },
    );
    repo.mutate(&controller, GitMutation::Unstage { paths: vec![path] });
    assert_eq!(std::fs::read(&target).unwrap(), b"raw");
}

#[test]
fn submodule_saved_state_preserves_commit_tracked_and_untracked_dimensions() {
    let repo = Repository::committed();
    let module = Repository::committed();
    git(
        &repo.root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            module.root.to_str().unwrap(),
            "module",
        ],
    );
    git(&repo.root, &["commit", "-am", "module"]);
    let module_root = repo.root.join("module");
    // Local commit identity is configured in the fixture, never the user store.
    git(
        &module_root,
        &["config", "user.email", "test@example.invalid"],
    );
    git(&module_root, &["config", "user.name", "test"]);
    git(&module_root, &["config", "commit.gpgsign", "false"]);
    std::fs::write(module_root.join("tracked.txt"), "module commit\n").unwrap();
    git(&module_root, &["commit", "-am", "change module"]);
    std::fs::write(module_root.join("tracked.txt"), "module dirty\n").unwrap();
    std::fs::write(module_root.join("untracked"), "new").unwrap();
    let status = repo
        .controller()
        .status(&GitCancellation::default())
        .unwrap()
        .value;
    let entry = status
        .paths
        .iter()
        .find(|entry| entry.path == path("module"))
        .unwrap();
    let sub = entry.submodule.as_ref().unwrap();
    assert!(sub.commit_changed && sub.tracked_changes && sub.untracked_changes);
}

#[cfg(unix)]
#[test]
fn inherited_git_environment_cannot_retarget_a_bound_workspace() {
    // Run this public-seam control as a separate test process: never mutate
    // global environment in the shared test runner.
    const CHILD: &str = "MORINO_GIT_ENV_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let root = std::env::var_os("MORINO_GIT_ENV_ROOT").unwrap();
        let observation = controller(Path::new(&root))
            .status(&GitCancellation::default())
            .unwrap();
        assert_eq!(observation.value.head.branch.as_deref(), Some("main"));
        return;
    }
    let repo = Repository::committed();
    let foreign = Repository::committed();
    git(&foreign.root, &["branch", "-m", "foreign"]);
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "safety::inherited_git_environment_cannot_retarget_a_bound_workspace",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .env("MORINO_GIT_ENV_ROOT", &repo.root)
        .env("GIT_DIR", foreign.root.join(".git"))
        .env("GIT_WORK_TREE", &foreign.root)
        .env("GIT_INDEX_FILE", foreign.root.join(".git/index"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
