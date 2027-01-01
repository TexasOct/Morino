use std::{
    any::Any,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use morino_api::{ServiceId, WorkspaceKey};
use morino_sync::PoisonExt;
use morino_ui_core::runtime::{scope::PrewarmTarget, tasks};
use morino_ui_workspace::{
    prewarm::{Completion, PrewarmResources},
    workers::WorkspaceWorkers,
};

use super::super::lifecycle::WorkerTurn;
use crate::{
    ipc::backend::RemoteWorkspace,
    runtime::{Observation, TaskOutcome, Worker, connection::Connection, failure::Failure},
};

pub(in crate::runtime) struct Ready {
    pub(super) observation: Observation,
    resources: Option<PrewarmResources>,
}

impl Worker {
    pub(in crate::runtime) fn release_prewarm_for_workspaces(
        &mut self,
        keys: &[WorkspaceKey],
        workers: &mut WorkspaceWorkers,
    ) -> bool {
        let mut released_in_flight = false;
        let mut evicted_ready = Vec::new();
        for key in keys {
            let (had_acquiring, evicted) = self.prewarm.evict_workspace(key);
            released_in_flight |= had_acquiring;
            if let Some(ready) = evicted {
                evicted_ready.push(ready);
            }
        }
        for mut ready in evicted_ready {
            if let Some(mut resources) = ready.resources.take() {
                let mut turn = self.worker_turn();
                resources.cancel(
                    ready.observation.workspace.key(),
                    &ready.observation.service,
                    workers,
                    &mut turn,
                );
            }
            ready.observation.observer.withdraw();
            drop(ready);
        }
        let mut outcomes = self.task_outcomes.lock_or_recover();
        outcomes.retain(|outcome| {
            !matches!(
                outcome,
                TaskOutcome::WorkspacePrewarmed { key, .. } if keys.contains(key)
            )
        });
        if released_in_flight {
            self.tasks
                .cancel_groups(|group| matches!(group, tasks::TaskGroup::Prewarm));
            self.prewarm.cancel_pending(|key, ticket| {
                outcomes.iter().any(|outcome| {
                    matches!(
                        outcome,
                        TaskOutcome::WorkspacePrewarmed {
                            key: completed,
                            ticket: completed_ticket,
                            ..
                        } if key == completed && ticket == *completed_ticket
                    )
                })
            });
        }
        released_in_flight
    }

    pub(in crate::runtime) fn poll_workspace_prewarm(&mut self) {
        if !self.policy.allow_background_prewarm || self.activity.is_background_or_suspended() {
            return;
        }
        if !self.prewarm_window_ready.load(Ordering::Acquire) || self.presentation.get().is_none() {
            return;
        }
        if !self.model.connected || self.model.request != self.request.load(Ordering::Acquire) {
            return;
        }
        let mut workspace_runtime = self
            .workspace_runtime
            .take()
            .expect("workspace runtime mounted");
        let Self {
            prewarm,
            tasks,
            request,
            ui_wake,
            stop,
            model,
            presentation,
            daemons,
            backend,
            task_outcomes,
            ..
        } = self;
        let workers = workspace_runtime.workers_mut();
        let candidates = morino_ui_workspace::prewarm::candidates(
            model.all_connected_workspaces(),
            |backend_id| model.projects_for_backend(backend_id),
            |backend_id| {
                let control = daemons
                    .control_for_backend(backend, backend_id)
                    .ok()?
                    .clone();
                let daemon = control.daemon_service_id().ok()?;
                Some((control, daemon))
            },
            |key| {
                model
                    .member_activity
                    .get(key)
                    .map_or(0, |activity| activity.running)
            },
        );
        let evicted = prewarm.poll_ready(
            |key, current| {
                candidates
                    .iter()
                    .any(|(row, _, daemon)| &row.key == key && daemon == current)
            },
            |ready| {
                if ready.observation.workspace.invalidation().is_some() {
                    return None;
                }
                ready.observation.observer.poll(&ready.observation.backend);
                if ready.observation.observer.is_closed()
                    || ready.observation.observer.is_released()
                {
                    return None;
                }
                let mut turn = WorkerTurn {
                    stop,
                    request,
                    active_request: model.request,
                    scope_healthy: false,
                    tasks,
                    ui_wake,
                };
                if ready.resources.is_none() {
                    let owner: Arc<dyn Any + Send + Sync> = ready.observation.workspace.clone();
                    let target = PrewarmTarget {
                        service: &ready.observation.service,
                        workspace: ready.observation.workspace.key(),
                        root: ready.observation.workspace.workspace_root(),
                        requests: ready.observation.workspace.requests(),
                        owner: &owner,
                        store: presentation.get(),
                    };
                    ready.resources = Some(PrewarmResources::start(&target, workers, &mut turn));
                }
                Some(ready.resources.as_mut().is_none_or(|resources| {
                    resources.poll(
                        ready.observation.workspace.key(),
                        &ready.observation.service,
                        workers,
                        &mut turn,
                    )
                }))
            },
            |key| {
                model
                    .member_activity
                    .get(key)
                    .is_some_and(|activity| activity.running > 0)
            },
        );
        if evicted.iter().any(|ready| ready.resources.is_some()) {
            let mut turn = WorkerTurn {
                stop,
                request,
                active_request: model.request,
                scope_healthy: false,
                tasks,
                ui_wake,
            };
            for ready in evicted {
                if let Some(mut resources) = ready.resources {
                    resources.cancel(
                        ready.observation.workspace.key(),
                        &ready.observation.service,
                        workers,
                        &mut turn,
                    );
                }
            }
        }
        self.workspace_runtime = Some(workspace_runtime);
        for (row, control, daemon) in candidates {
            let key = row.key.clone();
            let Some(ticket) = prewarm.admit(&key, &daemon, model.selected.as_ref()) else {
                continue;
            };
            let project = row.project_id.clone();
            let outcomes = task_outcomes.clone();
            tasks.spawn_group(tasks::TaskGroup::Prewarm, async move {
                let result = match tokio::time::timeout(
                    Duration::from_secs(5),
                    control.open_workspace_key_at_async(
                        key.clone(),
                        &daemon,
                        &project,
                        ticket,
                        tasks::sleep,
                    ),
                )
                .await
                {
                    Ok(result) => result.map(Arc::new).map_err(Failure::from),
                    Err(_) => Err("Workspace prewarm acquisition timed out".into()),
                };
                outcomes
                    .lock_or_recover()
                    .push_back(TaskOutcome::WorkspacePrewarmed {
                        key,
                        ticket,
                        daemon,
                        result,
                    });
            });
        }
    }

    pub(super) fn finish_workspace_prewarm(
        &mut self,
        key: WorkspaceKey,
        ticket: u64,
        daemon: ServiceId,
        result: Result<Arc<RemoteWorkspace>, Failure>,
    ) -> bool {
        let current_daemon = self
            .model
            .all_connected_workspaces()
            .any(|row| row.key == key)
            .then(|| {
                self.daemons
                    .control_for_backend(&self.backend, &key.backend)
                    .ok()
            })
            .flatten()
            .and_then(|control| control.daemon_service_id().ok());
        match self.prewarm.complete(
            &key,
            &daemon,
            ticket,
            super::opening(&self.model, &self.request),
            current_daemon.as_ref(),
        ) {
            Completion::Discard => return false,
            Completion::Foreground(selection) => {
                let result = match result.and_then(Observation::subscribe) {
                    Ok(observation) => {
                        self.finish_workspace_observation(selection, daemon, observation)
                    }
                    Err(_) => self.retry_workspace_acquisition(selection, daemon),
                };
                if let Err(error) = result {
                    self.report_failure("select", error, Duration::ZERO);
                }
                return true;
            }
            Completion::Background => {}
        }
        if let Ok(observation) = result.and_then(Observation::subscribe)
            && observation.daemon_service == daemon
            && observation.workspace.key() == &key
            && self.presentation.get().is_some()
        {
            self.prewarm.retain(
                key,
                daemon,
                Ready {
                    observation,
                    resources: None,
                },
            );
        }
        false
    }
}

impl Connection {
    pub(crate) fn prewarm_after_window_layout(&self) {
        if !self.prewarm_window_ready.swap(true, Ordering::AcqRel) {
            self.wake_worker();
        }
    }
}
