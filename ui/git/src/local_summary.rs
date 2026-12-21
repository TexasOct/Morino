//! Sidebar summaries for registered workspaces across local and remote daemons.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use octarium_api::{BackendId, ErrorCode, WorkspaceKey};
use octarium_ui_core::{
    ipc::request::{RequestError, Requests},
    runtime::scope::BackendRequests,
};
use octarium_wire::{
    WIRE_SCHEMA_VERSION,
    git::{
        MAX_GIT_SUMMARY_WORKSPACES, OPERATION_GIT_SUMMARIES, WireGitSummariesReply,
        WireGitSummariesRequest,
    },
    ids::WireWorkspaceKey,
};

use crate::reader::WorkspaceGitSummary;

/// Location and identity of a workspace in the host registry.
pub struct WorkspaceLocation<'a> {
    pub key: &'a WorkspaceKey,
    pub root: &'a Path,
    pub local: bool,
}

#[derive(Clone)]
struct Target {
    key: WorkspaceKey,
    root: PathBuf,
    local: bool,
    requests: Option<Arc<Requests>>,
}

impl PartialEq for Target {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.root == other.root
            && self.local == other.local
            && match (&self.requests, &other.requests) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

impl Eq for Target {}

#[derive(Default)]
pub struct Sweep {
    targets: Option<Vec<Target>>,
    scanned_at: Option<Instant>,
    generation: u64,
}

impl Sweep {
    pub(crate) fn invalidate(&mut self) {
        self.targets = None;
        self.generation = self.generation.wrapping_add(1);
    }

    /// Replace the scheduled sweep when its targets or freshness change.
    /// `replace(None)` cancels obsolete work when no scannable targets remain.
    pub fn refresh<'a>(
        &mut self,
        connected: bool,
        workspaces: impl Iterator<Item = WorkspaceLocation<'a>>,
        backend_requests: &[BackendRequests],
        now: Instant,
        replace: impl FnOnce(Option<Scan>),
    ) {
        if !connected {
            return;
        }
        let targets = workspaces
            .filter_map(|workspace| {
                let requests = backend_requests
                    .iter()
                    .find(|entry| entry.backend == workspace.key.backend)
                    .map(|entry| entry.requests.clone());
                let scannable = requests.is_some() || (workspace.local && workspace.root.is_dir());
                scannable.then(|| Target {
                    key: workspace.key.clone(),
                    root: workspace.root.to_path_buf(),
                    local: workspace.local,
                    requests,
                })
            })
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
    targets: Vec<Target>,
}

pub struct CompletedSweep {
    generation: u64,
    entries: Vec<(WorkspaceKey, PathBuf, WorkspaceGitSummary)>,
}

impl Scan {
    pub async fn run(self) -> Option<CompletedSweep> {
        tokio::task::spawn_blocking(move || {
            let mut entries = Vec::new();
            let mut local_cache: HashMap<PathBuf, Option<WorkspaceGitSummary>> = HashMap::new();
            let mut remote_groups: HashMap<BackendId, (Arc<Requests>, Vec<Target>)> =
                HashMap::new();
            let mut fallback_locals = Vec::new();

            for target in self.targets {
                if let Some(requests) = target.requests.clone() {
                    remote_groups
                        .entry(target.key.backend.clone())
                        .or_insert_with(|| (requests, Vec::new()))
                        .1
                        .push(target);
                } else if target.local && target.root.is_dir() {
                    fallback_locals.push(target);
                }
            }

            for (_backend, (requests, group)) in remote_groups {
                for chunk in group.chunks(MAX_GIT_SUMMARY_WORKSPACES) {
                    let payload = match serde_json::to_value(WireGitSummariesRequest {
                        schema: WIRE_SCHEMA_VERSION,
                        workspaces: chunk
                            .iter()
                            .map(|target| WireWorkspaceKey::from(&target.key))
                            .collect(),
                    }) {
                        Ok(value) => value,
                        Err(_) => continue,
                    };
                    match requests.call::<WireGitSummariesReply>(OPERATION_GIT_SUMMARIES, payload) {
                        Ok(reply) if octarium_wire::schema_is_supported(reply.schema) => {
                            for entry in reply.summaries {
                                let Ok(key) = entry.workspace.to_api() else {
                                    continue;
                                };
                                entries.push((
                                    key,
                                    entry.root.to_path_buf(),
                                    WorkspaceGitSummary {
                                        branch: entry.branch,
                                        worktree: entry.worktree.to_path_buf(),
                                        linked_worktree: entry.linked_worktree,
                                    },
                                ));
                            }
                        }
                        Err(RequestError::Unsupported(_)) => {
                            fallback_locals.extend(
                                chunk.iter().filter(|t| t.local && t.root.is_dir()).cloned(),
                            );
                        }
                        Err(RequestError::Operation(error))
                            if error.code == ErrorCode::Unsupported =>
                        {
                            fallback_locals.extend(
                                chunk.iter().filter(|t| t.local && t.root.is_dir()).cloned(),
                            );
                        }
                        Ok(_) | Err(_) => {}
                    }
                }
            }

            for target in fallback_locals {
                let result = local_cache
                    .entry(target.root.clone())
                    .or_insert_with(|| probe_path(&target.root));
                if let Some(summary) = result {
                    entries.push((target.key, target.root, summary.clone()));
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
        sweep.refresh(false, workspaces(), &[], now, |_| {
            panic!("disconnected sweep")
        });
        sweep.refresh(true, workspaces(), &[], now, |scan| {
            let targets: Vec<_> = scan
                .unwrap()
                .targets
                .into_iter()
                .map(|target| (target.key, target.root))
                .collect();
            assert_eq!(targets, vec![(local.clone(), dir.clone())]);
        });
        sweep.refresh(true, workspaces(), &[], now, |_| panic!("duplicate sweep"));
        sweep.invalidate();
        sweep.refresh(true, workspaces(), &[], now, |scan| assert!(scan.is_some()));
        sweep.refresh(true, workspaces().skip(1), &[], now, |scan| {
            assert!(scan.is_none())
        });
    }

    #[test]
    fn refresh_includes_remote_workspaces_when_backend_lane_exists() {
        struct DummyTransport;
        impl octarium_transport::Transport for DummyTransport {
            fn send(&mut self, _frame: &[u8]) -> Result<(), octarium_transport::TransportError> {
                Ok(())
            }
            fn receive(&mut self) -> Result<Vec<u8>, octarium_transport::TransportError> {
                Err(octarium_transport::TransportError::Closed)
            }
        }
        let backend = BackendId::parse("remote-git").unwrap();
        let key = WorkspaceKey {
            backend: backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let root = PathBuf::from("/nonexistent-remote-repo");
        let lane = Arc::new(octarium_ui_core::ipc::control_lane::ControlLane::new(
            Box::new(DummyTransport),
            |_| Vec::new(),
        ));
        let outbound = Arc::new(octarium_ui_core::ipc::outbound::Outbound::new(
            Box::new(DummyTransport),
            octarium_protocol::Limits::default(),
            lane,
        ));
        let server = octarium_protocol::ServerIdentity {
            backend_id: backend.as_str().to_owned(),
            epoch: octarium_protocol::Epoch(1),
            hostname: None,
        };
        let requests = Arc::new(Requests::new(outbound, server));
        let backend_requests = [BackendRequests { backend, requests }];
        let mut sweep = Sweep::default();
        sweep.refresh(
            true,
            [WorkspaceLocation {
                key: &key,
                root: &root,
                local: false,
            }]
            .into_iter(),
            &backend_requests,
            Instant::now(),
            |scan| {
                let targets = scan.expect("remote scan").targets;
                assert_eq!(targets.len(), 1);
                assert_eq!(targets[0].key, key);
                assert_eq!(targets[0].root, root);
                assert!(targets[0].requests.is_some());
            },
        );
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
