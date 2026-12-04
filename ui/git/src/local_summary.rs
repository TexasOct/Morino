//! Sidebar summaries for registered workspaces on the local filesystem.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use octarium_api::WorkspaceKey;

use crate::reader::WorkspaceGitSummary;

#[derive(Default)]
pub struct Sweep {
    targets: Option<Vec<(WorkspaceKey, PathBuf)>>,
    scanned_at: Option<Instant>,
}

impl Sweep {
    pub fn invalidate(&mut self) {
        self.targets = None;
    }

    pub fn begin(&mut self, targets: &[(WorkspaceKey, PathBuf)], now: Instant) -> bool {
        const INTERVAL: Duration = Duration::from_secs(60);
        if self.targets.as_deref() == Some(targets)
            && self
                .scanned_at
                .is_some_and(|at| now.duration_since(at) < INTERVAL)
        {
            return false;
        }
        self.targets = Some(targets.to_vec());
        self.scanned_at = Some(now);
        true
    }
}

pub fn probe(targets: &[(WorkspaceKey, PathBuf)]) -> Vec<(WorkspaceKey, WorkspaceGitSummary)> {
    let mut cache = HashMap::new();
    let mut entries = Vec::new();
    for (key, path) in targets {
        let result = cache
            .entry(path.as_path())
            .or_insert_with(|| probe_path(path));
        if let Some(summary) = result {
            entries.push((key.clone(), summary.clone()));
        }
    }
    entries
}

fn probe_path(path: &Path) -> Option<WorkspaceGitSummary> {
    let rev = Command::new("git")
        .arg("-C")
        .arg(path)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ])
        .output()
        .ok()?;
    if !rev.status.success() {
        return None;
    }
    let stdout = String::from_utf8(rev.stdout).ok()?;
    let mut lines = stdout.lines();
    let worktree = PathBuf::from(lines.next()?.trim());
    let git_dir = PathBuf::from(lines.next()?.trim());
    let common_dir = PathBuf::from(lines.next()?.trim());
    let branch = Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty());
    Some(WorkspaceGitSummary {
        branch,
        worktree,
        linked_worktree: git_dir != common_dir,
    })
}
