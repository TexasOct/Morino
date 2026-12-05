//! Sidebar summaries for registered workspaces on the local filesystem.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use octarium_api::WorkspaceKey;

use crate::reader::WorkspaceGitSummary;

/// Location and identity of a workspace in the host registry.
pub struct WorkspaceLocation<'a> {
    pub key: &'a WorkspaceKey,
    pub root: &'a Path,
    pub local: bool,
}

#[derive(Default)]
pub struct Sweep {
    targets: Option<Vec<(WorkspaceKey, PathBuf)>>,
    scanned_at: Option<Instant>,
    generation: u64,
}

impl Sweep {
    pub(crate) fn invalidate(&mut self) {
        self.targets = None;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Replace the scheduled sweep when its targets or freshness change.
    /// `replace(None)` cancels obsolete work when no local targets remain.
    pub fn refresh<'a>(
        &mut self,
        connected: bool,
        workspaces: impl Iterator<Item = WorkspaceLocation<'a>>,
        now: Instant,
        replace: impl FnOnce(Option<Scan>),
    ) {
        if !connected {
            return;
        }
        let targets = workspaces
            .filter(|workspace| workspace.local && workspace.root.is_dir())
            .map(|workspace| (workspace.key.clone(), workspace.root.to_path_buf()))
            .collect::<Vec<_>>();
        const INTERVAL: Duration = Duration::from_secs(60);
        if self.targets.as_deref() == Some(targets.as_slice())
            && self
                .scanned_at
                .is_some_and(|at| now.duration_since(at) < INTERVAL)
        {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        self.targets = Some(targets.clone());
        self.scanned_at = Some(now);
        replace((!targets.is_empty()).then_some(Scan {
            generation: self.generation,
            targets,
        }));
    }

    pub fn apply(
        &self,
        sweep: CompletedSweep,
        is_current: impl Fn(&WorkspaceKey, &Path) -> bool,
        summaries: &mut HashMap<WorkspaceKey, WorkspaceGitSummary>,
    ) -> bool {
        if sweep.generation != self.generation {
            return false;
        }
        let mut changed = false;
        for (key, path, summary) in sweep.entries {
            if is_current(&key, &path) && summaries.get(&key) != Some(&summary) {
                summaries.insert(key, summary);
                changed = true;
            }
        }
        changed
    }
}

pub struct Scan {
    generation: u64,
    targets: Vec<(WorkspaceKey, PathBuf)>,
}

pub struct CompletedSweep {
    generation: u64,
    entries: Vec<(WorkspaceKey, PathBuf, WorkspaceGitSummary)>,
}

impl Scan {
    pub async fn run(self) -> Option<CompletedSweep> {
        tokio::task::spawn_blocking(move || {
            let mut entries = Vec::new();
            let mut cache = HashMap::new();
            for (key, path) in &self.targets {
                let result = cache
                    .entry(path.as_path())
                    .or_insert_with(|| probe_path(path));
                if let Some(summary) = result {
                    entries.push((key.clone(), path.clone(), summary.clone()));
                }
            }
            (!entries.is_empty()).then_some(CompletedSweep {
                generation: self.generation,
                entries,
            })
        })
        .await
        .ok()
        .flatten()
    }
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

#[cfg(test)]
mod tests {
    use octarium_api::BackendId;
    use octarium_domain::workspace::WorkspaceId;

    use super::*;

    #[test]
    fn refresh_replaces_only_changed_or_invalidated_local_targets() {
        let backend = BackendId::parse("git-sweep").unwrap();
        let key = || WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let (local, remote, file) = (key(), key(), key());
        let dir = std::env::current_dir().unwrap();
        let executable = std::env::current_exe().unwrap();
        let workspaces = || {
            [
                WorkspaceLocation {
                    key: &local,
                    root: &dir,
                    local: true,
                },
                WorkspaceLocation {
                    key: &remote,
                    root: &dir,
                    local: false,
                },
                WorkspaceLocation {
                    key: &file,
                    root: &executable,
                    local: true,
                },
            ]
            .into_iter()
        };
        let mut sweep = Sweep::default();
        let now = Instant::now();
        sweep.refresh(false, workspaces(), now, |_| panic!("disconnected sweep"));
        sweep.refresh(true, workspaces(), now, |scan| {
            assert_eq!(scan.unwrap().targets, vec![(local.clone(), dir.clone())]);
        });
        sweep.refresh(true, workspaces(), now, |_| panic!("duplicate sweep"));
        sweep.invalidate();
        sweep.refresh(true, workspaces(), now, |scan| assert!(scan.is_some()));
        sweep.refresh(true, workspaces().skip(1), now, |scan| {
            assert!(scan.is_none())
        });
    }

    #[test]
    fn sweep_refuses_a_retargeted_root_and_an_invalidated_scan() {
        let key = WorkspaceKey {
            backend: BackendId::parse("git-sweep").unwrap(),
            workspace: WorkspaceId::new(),
        };
        let path = PathBuf::from("/old");
        let summary = WorkspaceGitSummary {
            branch: Some("main".into()),
            worktree: path.clone(),
            linked_worktree: false,
        };
        let mut sweep = Sweep::default();
        let completed = || CompletedSweep {
            generation: 0,
            entries: vec![(key.clone(), path.clone(), summary.clone())],
        };
        let mut summaries = HashMap::new();
        assert!(!sweep.apply(
            completed(),
            |_, root| root == Path::new("/new"),
            &mut summaries
        ));
        assert!(sweep.apply(completed(), |_, root| root == path, &mut summaries));
        sweep.invalidate();
        summaries.clear();
        assert!(!sweep.apply(completed(), |_, _| true, &mut summaries));
        assert!(summaries.is_empty());
    }
}
