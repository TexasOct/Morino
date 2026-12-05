//! Bind Git's runtime to the host workspace and task driver.
use octarium_ui_git::overview::{ObservationTurn, OverviewKey};

use octarium_sync::PoisonExt;

use super::*;

pub(super) fn overview_key(observation: &Observation) -> OverviewKey {
    OverviewKey {
        service: observation.service.clone(),
        workspace: observation.workspace.key().clone(),
        root: observation.workspace.workspace_root().to_path_buf(),
    }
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
        self.request.load(Ordering::Acquire) == request
            && self.observation.as_ref().is_some_and(|observation| {
                observation
                    .git_overview
                    .admits(&self.git_demand, request, &observation.service)
            })
    }

    pub(super) fn poll_git_overview(&mut self) {
        let Some(observation) = &mut self.observation else {
            return;
        };
        observation.git_overview.poll(
            ObservationTurn {
                key: overview_key(observation),
                request: self.model.request,
                demand: &self.git_demand,
                current_request: &|| self.request.load(Ordering::Acquire),
                waker: self.tasks.waker(),
            },
            || observation.workspace.observe_git_overview(),
            &mut self.git,
            &mut self.git_status_cache,
            &mut self.model.workspace_git,
        );
    }

    pub(super) fn submit_git_intent(&mut self, intent: GitIntent) {
        if self.git_is_wanted(intent.scope.request) {
            if self
                .git
                .submit_and_invalidate_summary(intent, &mut self.git_probe)
            {
                self.maybe_probe_workspace_git();
            }
            self.model.git = self.git.view.clone();
        }
    }

    pub(super) fn withdraw_git(&mut self) {
        if let Some(observation) = &mut self.observation {
            observation.git_overview = Default::default();
        }
        self.git.withdraw();
        self.model.git = Default::default();
    }

    pub(super) fn tick_git(&mut self) -> bool {
        self.git_is_wanted(self.model.request) && self.git.tick()
    }

    pub(super) fn maybe_probe_workspace_git(&mut self) {
        if !self.model.connected {
            return;
        }
        let targets = self.model.workspaces.iter().filter_map(|row| {
            let is_local = self.model.daemon_for_backend(&row.key.backend).map_or_else(
                || self.backend.local_socket().is_some(),
                |daemon| {
                    matches!(
                        daemon.endpoint,
                        snapshot::DaemonEndpointSummary::Unix { .. }
                    )
                },
            );
            is_local.then(|| (row.key.clone(), row.root().to_path_buf()))
        });
        let Some(scan) = self.git_probe.begin(targets, std::time::Instant::now()) else {
            return;
        };
        let group = tasks::TaskGroup::WorkspaceGit;
        self.tasks.cancel_where(|current| current == group);
        if scan.is_empty() {
            return;
        }
        let outcomes = self.task_outcomes.clone();
        self.tasks.spawn(group, async move {
            if let Some(sweep) = scan.run().await {
                outcomes
                    .lock_or_recover()
                    .push_back(TaskOutcome::WorkspaceGitReady { sweep });
            }
        });
    }
}
