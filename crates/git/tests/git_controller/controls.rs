use std::{
    ffi::OsString,
    time::{Duration, Instant},
};

use morino_api::error::ErrorCode;
use morino_git::{GitCancellation, GitController, GitOptions};

use super::support::{Repository, git, key};

#[test]
fn unavailable_nonrepository_and_cancelled_are_structured_failures() {
    let repo = Repository::committed();
    let missing = GitOptions {
        executable: OsString::from("/no-such-morino-git"),
        ..GitOptions::default()
    };
    let error = GitController::open(key(), &repo.root, missing, &GitCancellation::default())
        .err()
        .unwrap();
    assert_eq!(error.code, ErrorCode::NotFound);
    let not_repo = tempfile::tempdir().unwrap();
    let error = GitController::open(
        key(),
        not_repo.path(),
        GitOptions::default(),
        &GitCancellation::default(),
    )
    .err()
    .unwrap();
    assert_eq!(error.code, ErrorCode::NotFound);
    let controller = repo.controller();
    let cancelled = GitCancellation::default();
    cancelled.cancel();
    let error = controller.status(&cancelled).unwrap_err();
    assert_eq!(error.code, ErrorCode::Cancelled);
    assert!(error.resource.is_some());
    assert!(
        controller
            .status(&GitCancellation::default())
            .unwrap()
            .value
            .is_clean()
    );
}

#[test]
fn reopening_the_same_workspace_allocates_a_new_incarnation() {
    let repo = Repository::committed();
    let key = key();
    let first = GitController::open(
        key.clone(),
        &repo.root,
        GitOptions::default(),
        &GitCancellation::default(),
    )
    .unwrap();
    let second = GitController::open(
        key,
        &repo.root,
        GitOptions::default(),
        &GitCancellation::default(),
    )
    .unwrap();
    let old = first.status(&GitCancellation::default()).unwrap();
    let new = second.status(&GitCancellation::default()).unwrap();
    assert_eq!(old.workspace, new.workspace);
    assert_eq!(old.revision, new.revision);
    assert_ne!(old.service, new.service);
    assert_eq!(&new.service, second.service());
}

#[test]
fn changed_repository_binding_is_refused_instead_of_retargeted() {
    let repo = Repository::committed();
    let controller = repo.controller();
    std::fs::rename(repo.root.join(".git"), repo.root.join("old-git")).unwrap();
    git(&repo.root, &["init", "-b", "replacement"]);
    assert_eq!(
        controller
            .status(&GitCancellation::default())
            .unwrap_err()
            .code,
        ErrorCode::ChangedDuringOperation
    );
}

#[cfg(unix)]
fn script(root: &std::path::Path, body: &str) -> OsString {
    use std::os::unix::fs::PermissionsExt;
    let path = root.join("fake-git");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    path.into_os_string()
}

#[cfg(unix)]
#[test]
fn deadline_cancellation_and_output_limit_are_bounded_on_real_children() {
    let repo = Repository::committed();
    let wrapper = |body: &str| {
        format!(
            "for arg in \"$@\"; do\n  if [ \"$arg\" = status ] && [ -f '{}' ]; then {body}; fi\ndone\nexec git \"$@\"",
            repo.root.join("trigger").display()
        )
    };
    let fake = script(repo.temp.path(), &wrapper("sleep 30"));
    let options = GitOptions {
        executable: fake.clone(),
        timeout: Duration::from_secs(2),
        output_limit: 4096,
    };
    let controller =
        GitController::open(key(), &repo.root, options, &GitCancellation::default()).unwrap();
    repo.write("trigger", "go");
    let start = Instant::now();
    assert_eq!(
        controller
            .status(&GitCancellation::default())
            .unwrap_err()
            .code,
        ErrorCode::DeadlineExceeded
    );
    assert!(start.elapsed() < Duration::from_secs(5));
    std::fs::remove_file(repo.root.join("trigger")).unwrap();
    let ready = repo.root.join("ready");
    let fake = script(
        repo.temp.path(),
        &wrapper(&format!("printf ready > '{}'; sleep 30", ready.display())),
    );
    let controller = GitController::open(
        key(),
        &repo.root,
        GitOptions {
            executable: fake,
            timeout: Duration::from_secs(3),
            ..GitOptions::default()
        },
        &GitCancellation::default(),
    )
    .unwrap();
    repo.write("trigger", "go");
    let cancel = GitCancellation::default();
    let trigger = cancel.clone();
    std::thread::scope(|scope| {
        let job = scope.spawn(|| controller.status(&cancel));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !ready.exists() {
            assert!(Instant::now() < deadline, "Git child did not enter");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(
            controller
                .status(&GitCancellation::default())
                .unwrap_err()
                .code,
            ErrorCode::Busy
        );
        trigger.cancel();
        assert_eq!(job.join().unwrap().unwrap_err().code, ErrorCode::Cancelled);
    });
    std::fs::remove_file(repo.root.join("trigger")).unwrap();
    let fake = script(
        repo.temp.path(),
        &wrapper("while :; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'; done"),
    );
    let controller = GitController::open(
        key(),
        &repo.root,
        GitOptions {
            executable: fake,
            output_limit: 1000,
            ..GitOptions::default()
        },
        &GitCancellation::default(),
    )
    .unwrap();
    repo.write("trigger", "go");
    assert_eq!(
        controller
            .status(&GitCancellation::default())
            .unwrap_err()
            .code,
        ErrorCode::Oversized
    );
}

#[cfg(unix)]
#[test]
fn unsupported_git_is_not_treated_as_an_empty_repository() {
    let temp = tempfile::tempdir().unwrap();
    let options = GitOptions {
        executable: script(temp.path(), "printf unsupported >&2; exit 129"),
        ..GitOptions::default()
    };
    assert_eq!(
        GitController::open(key(), temp.path(), options, &GitCancellation::default())
            .err()
            .unwrap()
            .code,
        ErrorCode::Unsupported
    );
}
