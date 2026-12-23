use std::{
    path::{Path, PathBuf},
    process::Command,
};

use octarium_api::{
    git::{GitMutation, GitPath},
    identity::{BackendId, WorkspaceKey},
};
use octarium_domain::workspace::WorkspaceId;
use octarium_git::{GitCancellation, GitController, GitOptions};
use tempfile::TempDir;

pub(super) struct Repository {
    pub temp: TempDir,
    pub root: PathBuf,
}

impl Repository {
    pub fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "user.email", "test@example.invalid"]);
        git(&root, &["config", "user.name", "Git controller test"]);
        git(&root, &["config", "commit.gpgsign", "false"]);
        git(&root, &["config", "core.autocrlf", "false"]);
        Self {
            temp,
            root: std::fs::canonicalize(root).unwrap(),
        }
    }

    pub fn committed() -> Self {
        let repo = Self::new();
        repo.write("tracked.txt", "base\n");
        git(&repo.root, &["add", "."]);
        git(&repo.root, &["commit", "-m", "initial"]);
        repo
    }

    pub fn write(&self, name: &str, text: &str) {
        let path = self.root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub fn controller(&self) -> GitController {
        controller(&self.root)
    }

    pub fn mutate(&self, controller: &GitController, mutation: GitMutation) {
        controller
            .mutate(mutation, &GitCancellation::default())
            .unwrap();
    }
}

pub(super) fn key() -> WorkspaceKey {
    WorkspaceKey {
        backend: BackendId::parse("git-tests").unwrap(),
        workspace: WorkspaceId::new(),
    }
}

pub(super) fn controller(root: &Path) -> GitController {
    GitController::open(
        key(),
        root,
        GitOptions::default(),
        &GitCancellation::default(),
    )
    .unwrap()
}

pub(super) fn path(name: &str) -> GitPath {
    GitPath::new(name.as_bytes().to_vec()).unwrap()
}

pub(super) fn git(root: &Path, args: &[&str]) -> Vec<u8> {
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("LC_ALL", "C");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_")
            && key != "GIT_CONFIG_NOSYSTEM"
            && key != "GIT_CONFIG_GLOBAL"
        {
            command.env_remove(key);
        }
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}
