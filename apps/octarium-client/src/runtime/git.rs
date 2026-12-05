//! Bind Git's runtime to the host workspace and task driver.
use octarium_ui_git::{
    local_summary::WorkspaceLocation,
    overview::{ObservationTurn, OverviewKey, WorkspaceRegistration, register_workspace},
    runtime::{Foreground, Registration},
};

use octarium_sync::PoisonExt;

use super::*;

pub(super) fn overview_key(observation: &Observation) -> OverviewKey {
    OverviewKey {
        service: observation.service.clone(),
        workspace: observation.workspace.key().clone(),
        root: observation.workspace.workspace_root().to_path_buf(),
    }
}

pub(super) fn register_overview(workspace: &RemoteWorkspace) -> WorkspaceRegistration<'_> {
    register_workspace(
        workspace.requests(),
        workspace.subscription_lane(),
        workspace.backend().identity(),
        workspace.key(),
    )
}

impl Connection {
    pub(crate) fn set_git_demand(&self, request: u64, service: Option<ServiceId>) {
        let live =
            (!self.stop.load(Ordering::Acquire)).then(|| self.request.load(Ordering::Acquire));
        if self.git_demand.update(live, request, service) {
            self.wake_worker();
        }
    }
}

impl Worker {
    fn with_git_runtime<T>(&mut self, apply: impl FnOnce(Registration<'_>) -> T) -> T {
        apply(Registration {
            current_request: &|| self.request.load(Ordering::Acquire),
            demand: &self.git_demand,
            foreground: self.observation.as_mut().map(|observation| Foreground {
                service: &observation.service,
                observation: &mut observation.git_overview,
            }),
            reader: &mut self.git,
            sweep: &mut self.git_probe,
            published: &mut self.model.git,
        })
    }

    pub(super) fn poll_git_overview(&mut self) {
        let Some(observation) = &mut self.observation else {
            return;
        };
        observation.git_overview.poll_registered(
            ObservationTurn {
                key: overview_key(observation),
                request: self.model.request,
                demand: &self.git_demand,
                current_request: &|| self.request.load(Ordering::Acquire),
                waker: self.tasks.waker(),
            },
            register_overview(&observation.workspace),
            &mut self.git,
            &mut self.git_status_cache,
            &mut self.model.workspace_git,
        );
    }

    pub(super) fn submit_git_intent(&mut self, intent: GitIntent) {
        if self.with_git_runtime(|git| git.submit(intent)) {
            self.maybe_probe_workspace_git();
        }
    }

    pub(super) fn withdraw_git(&mut self) {
        self.with_git_runtime(|git| git.withdraw());
    }

    pub(super) fn tick_git(&mut self) -> bool {
        let request = self.model.request;
        self.with_git_runtime(|git| git.tick(request))
    }

    pub(super) fn maybe_probe_workspace_git(&mut self) {
        let workspaces = self.model.workspaces.iter().map(|row| WorkspaceLocation {
            key: &row.key,
            root: row.root(),
            local: self.model.daemon_for_backend(&row.key.backend).map_or_else(
                || self.backend.local_socket().is_some(),
                |daemon| {
                    matches!(
                        daemon.endpoint,
                        snapshot::DaemonEndpointSummary::Unix { .. }
                    )
                },
            ),
        });
        self.git_probe.refresh(
            self.model.connected,
            workspaces,
            std::time::Instant::now(),
            |scan| {
                let group = tasks::TaskGroup::WorkspaceGit;
                self.tasks.cancel_where(|current| current == group);
                if let Some(scan) = scan {
                    let outcomes = self.task_outcomes.clone();
                    self.tasks.spawn(group, async move {
                        if let Some(sweep) = scan.run().await {
                            outcomes
                                .lock_or_recover()
                                .push_back(TaskOutcome::WorkspaceGitReady { sweep });
                        }
                    });
                }
            },
        );
    }
}
