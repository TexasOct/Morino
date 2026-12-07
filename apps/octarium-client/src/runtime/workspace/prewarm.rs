use super::super::*;
use octarium_sync::PoisonExt;
use octarium_ui_workspace::prewarm::Completion;

pub(in crate::runtime) struct Ready {
    pub(super) observation: Observation,
    resources: Option<Resources>,
}

struct Resources {
    features_settled: bool,
    deadline: Instant,
}

impl Ready {
    fn settled(&self) -> bool {
        self.resources
            .as_ref()
            .is_some_and(|resources| resources.features_settled)
    }
}

impl Resources {
    fn start(
        observation: &Observation,
        store: Option<&octarium_ui_store::ClientStore>,
        features: &mut octarium_ui_runtime::feature::FeatureRegistry,
        ctx: &mut octarium_ui_runtime::feature::PollContext<'_>,
    ) -> Self {
        let owner: Arc<dyn std::any::Any + Send + Sync> = observation.workspace.clone();
        let target = octarium_ui_runtime::scope::PrewarmTarget {
            service: &observation.service,
            workspace: observation.workspace.key(),
            root: observation.workspace.workspace_root(),
            requests: observation.workspace.requests(),
            owner: &owner,
            store,
        };
        features.notify_prewarm(
            octarium_ui_runtime::feature::PrewarmEvent::Start(&target),
            ctx,
        );
        Self {
            features_settled: false,
            deadline: Instant::now() + Duration::from_secs(2),
        }
    }
}

impl Worker {
    pub(in crate::runtime) fn poll_workspace_prewarm(&mut self) {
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
        let features = workspace_runtime.features_mut();
        let candidates = octarium_ui_workspace::prewarm::candidates(
            workspace_rows(model),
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
                let mut ctx = octarium_ui_runtime::feature::PollContext {
                    now: Instant::now(),
                    stopping: stop.load(Ordering::Acquire),
                    active_request: model.request,
                    current_request: request,
                    scope_healthy: false,
                    tasks,
                    ui_wake,
                };
                if ready.resources.is_none() {
                    ready.resources = Some(Resources::start(
                        &ready.observation,
                        presentation.get(),
                        features,
                        &mut ctx,
                    ));
                }
                let Some(resources) = ready.resources.as_mut() else {
                    return Some(ready.settled());
                };
                if Instant::now() >= resources.deadline {
                    features.notify_prewarm(
                        octarium_ui_runtime::feature::PrewarmEvent::Cancel {
                            workspace: ready.observation.workspace.key(),
                            service: &ready.observation.service,
                        },
                        &mut ctx,
                    );
                    resources.features_settled = true;
                    return Some(ready.settled());
                }
                resources.features_settled = features.notify_prewarm(
                    octarium_ui_runtime::feature::PrewarmEvent::Poll {
                        workspace: ready.observation.workspace.key(),
                        service: &ready.observation.service,
                    },
                    &mut ctx,
                );
                Some(ready.settled())
            },
            |key| {
                model
                    .member_activity
                    .get(key)
                    .is_some_and(|activity| activity.running > 0)
            },
        );
        if evicted.iter().any(|ready| ready.resources.is_some()) {
            let mut ctx = octarium_ui_runtime::feature::PollContext {
                now: Instant::now(),
                stopping: stop.load(Ordering::Acquire),
                active_request: model.request,
                current_request: request,
                scope_healthy: false,
                tasks,
                ui_wake,
            };
            for ready in evicted {
                if ready.resources.is_some() {
                    features.notify_prewarm(
                        octarium_ui_runtime::feature::PrewarmEvent::Cancel {
                            workspace: ready.observation.workspace.key(),
                            service: &ready.observation.service,
                        },
                        &mut ctx,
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
        let current_daemon = workspace_rows(&self.model)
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

fn workspace_rows(model: &Snapshot) -> impl Iterator<Item = &snapshot::WorkspaceRow> {
    model.workspaces.iter().chain(
        model
            .daemons
            .iter()
            .filter(|daemon| daemon.connected)
            .flat_map(|daemon| &daemon.workspaces),
    )
}
