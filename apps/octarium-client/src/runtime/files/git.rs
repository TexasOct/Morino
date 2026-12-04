//! Coalesced, visibility-scoped demand for the Git overview replica.
use octarium_sync::PoisonExt;
pub(in crate::runtime) use octarium_ui_git::reader::OverviewDemand as DemandSlot;

use super::*;
use crate::ipc::remote::git_overview::Overview;

pub(in crate::runtime) type StatusCache = ReadCache<octarium_api::observe::resources::GitOverview>;

#[derive(Default)]
pub(in crate::runtime) struct Observation {
    generation: Option<u64>,
    stream: Option<Overview>,
}

impl Connection {
    pub(crate) fn set_git_demand(&self, request: u64, service: Option<ServiceId>) {
        if self.stop.load(Ordering::Acquire) || self.request.load(Ordering::Acquire) != request {
            return;
        }
        if self.git_demand.set(request, service) {
            self.wake_worker();
        }
    }
}

impl Worker {
    pub(super) fn git_is_wanted(&self, request: u64) -> bool {
        self.observation.as_ref().is_some_and(|observation| {
            let wanted = self.git_demand.wanted(request, &observation.service);
            wanted.is_some() && wanted == observation.git_overview.generation
        })
    }

    pub(in crate::runtime) fn reveal_cached_git_status(
        &mut self,
        observation: &super::super::Observation,
    ) {
        self.git.view.cached_overview = self
            .git_status_cache
            .restore(&ReadKey::from_observation(observation));
        if self.git.view.cached_overview.is_some() {
            self.git.view.overview_pending = true;
        }
    }

    pub(in crate::runtime) fn poll_git_overview(&mut self) {
        let Some(observation) = &mut self.observation else {
            return;
        };
        let request = self.model.request;
        let wanted = if self.request.load(Ordering::Acquire) == request {
            self.git_demand.wanted(request, &observation.service)
        } else {
            None
        };
        let (hide, open, failure, polled) = {
            let tracked = &mut observation.git_overview;
            let mut hide = false;
            let mut open = false;
            let mut failure = None;
            let mut polled = None;
            if tracked.generation != wanted {
                tracked.stream = None;
                tracked.generation = wanted;
                hide = true;
                if wanted.is_some() {
                    match observation.workspace.observe_git_overview() {
                        Ok(stream) => {
                            tracked.stream = Some(stream);
                            open = true;
                        }
                        Err(error) => failure = Some(error.to_string()),
                    }
                }
            }
            // Register and poll on open as well as on subsequent wakeups.
            if let Some(stream) = &mut tracked.stream {
                polled = Some(
                    stream
                        .poll_woken(self.tasks.waker())
                        .map(|next| next.cloned())
                        .map_err(|error| error.to_string()),
                );
            }
            (hide, open, failure, polled)
        };
        if hide {
            self.git.hide();
        }
        if !open && failure.is_none() && matches!(polled, None | Some(Ok(None))) {
            return;
        }
        let cache_key = ReadKey::from_observation(observation);
        if let Some(detail) = failure {
            self.git_status_cache.replace(cache_key, None);
            self.fail_git_presence(&detail);
            return;
        }
        if open {
            self.git.view.cached_overview = self.git_status_cache.restore(&cache_key);
            self.git.view.overview_pending = true;
        }
        let Some(result) = polled else {
            return;
        };
        // A result polled while the user switched, hid, or reopened the pane
        // belongs to the old demand, even if the service and request match.
        if wanted.is_none()
            || wanted != self.git_demand.wanted(request, &observation.service)
            || self.request.load(Ordering::Acquire) != request
        {
            return;
        }
        match result {
            Ok(Some(overview)) => {
                self.accept_git_overview(&overview, &cache_key.workspace, &cache_key.root);
                self.git_status_cache
                    .replace(cache_key, self.git.view.overview.clone());
            }
            Ok(None) => {}
            Err(detail) => {
                self.git_status_cache.replace(cache_key, None);
                self.fail_git_presence(&detail);
            }
        }
    }

    /// One overview value is either a repository or a typed reason it is not.
    /// Absence is stored as presence, never as an error string.
    fn accept_git_overview(
        &mut self,
        overview: &octarium_api::observe::resources::GitOverview,
        workspace: &WorkspaceKey,
        root: &std::path::Path,
    ) {
        if let Some(summary) = self.git.accept_overview(overview, root) {
            self.model.workspace_git.insert(workspace.clone(), summary);
        } else {
            self.model.workspace_git.remove(workspace);
        }
    }

    fn fail_git_presence(&mut self, detail: &str) {
        self.git.fail_overview(detail);
        if let Some(scope) = &self.git.view.scope {
            self.model.workspace_git.remove(&scope.workspace);
        }
    }

    /// Forget the probed workspace facts so the next probe re-reads them. A
    /// repository write changes facts the workspace list does not.
    pub(in crate::runtime) fn invalidate_workspace_git(&mut self) {
        self.git_probe_key = None;
    }

    pub(in crate::runtime) fn maybe_probe_workspace_git(&mut self) {
        if !self.model.connected {
            return;
        }
        let targets: Vec<(WorkspaceKey, std::path::PathBuf)> = self
            .model
            .workspaces
            .iter()
            .filter_map(|row| {
                let is_local = self.model.daemon_for_backend(&row.key.backend).map_or_else(
                    || self.backend.local_socket().is_some(),
                    |daemon| {
                        matches!(
                            daemon.endpoint,
                            snapshot::DaemonEndpointSummary::Unix { .. }
                        )
                    },
                );
                if !is_local {
                    return None;
                }
                let path = row.root();
                path.is_dir().then(|| (row.key.clone(), path.to_path_buf()))
            })
            .collect();
        // A sweep costs one `git` per local workspace, so it runs on a slow
        // clock rather than on every tick: the point is to catch facts that
        // changed outside this client, not to watch them closely.
        const SWEEP: std::time::Duration = std::time::Duration::from_secs(60);
        let now = std::time::Instant::now();
        let fresh = self
            .git_probe_at
            .is_some_and(|at| now.duration_since(at) < SWEEP);
        if fresh && self.git_probe_key.as_ref() == Some(&targets) {
            return;
        }
        self.git_probe_key = Some(targets.clone());
        self.git_probe_at = Some(now);
        self.tasks
            .cancel_where(|group| group == tasks::TaskGroup::WorkspaceGit);
        if targets.is_empty() {
            return;
        }
        let outcomes = self.task_outcomes.clone();
        self.tasks
            .spawn(tasks::TaskGroup::WorkspaceGit, async move {
                let entries = tokio::task::spawn_blocking(move || probe_paths(&targets))
                    .await
                    .unwrap_or_default();
                if !entries.is_empty() {
                    outcomes
                        .lock_or_recover()
                        .push_back(TaskOutcome::WorkspaceGitReady { entries });
                }
            });
    }
}

fn probe_paths(
    targets: &[(WorkspaceKey, std::path::PathBuf)],
) -> Vec<(WorkspaceKey, snapshot::WorkspaceGitSummary)> {
    let mut cache: HashMap<std::path::PathBuf, Option<snapshot::WorkspaceGitSummary>> =
        HashMap::new();
    let mut entries = Vec::new();
    for (key, path) in targets {
        let probed = cache
            .entry(path.clone())
            .or_insert_with(|| probe_git_summary(path));
        if let Some(summary) = probed {
            entries.push((key.clone(), summary.clone()));
        }
    }
    entries
}

fn probe_git_summary(path: &std::path::Path) -> Option<snapshot::WorkspaceGitSummary> {
    let rev = std::process::Command::new("git")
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
    let worktree = std::path::PathBuf::from(lines.next()?.trim());
    let git_dir = std::path::PathBuf::from(lines.next()?.trim());
    let common_dir = std::path::PathBuf::from(lines.next()?.trim());
    let head = std::process::Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
        .output()
        .ok();
    let branch = head
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    Some(snapshot::WorkspaceGitSummary {
        branch,
        worktree,
        linked_worktree: git_dir != common_dir,
    })
}
