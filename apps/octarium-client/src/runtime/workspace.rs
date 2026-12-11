//! Control connection, project registration and workspace acquisition.

pub(crate) mod backend;
pub(super) mod host;
pub(super) mod prewarm;

#[cfg(test)]
mod tests;

use octarium_domain::workspace::ProjectId;
use octarium_sync::PoisonExt;
use octarium_ui_workspace::{
    Acquisition, ObservationError, SourceError,
    prewarm::Claim,
    selection::{ObservedLease, Opening, SelectionRequest, retain_readings, validate_snapshot},
};

use crate::runtime::*;

pub(crate) type ProjectRegistration = Receiver<Result<ProjectId, String>>;

pub(super) struct AddProject {
    root: std::path::PathBuf,
    request: u64,
    service: ServiceId,
    result: SyncSender<Result<ProjectId, String>>,
}

impl Connection {
    pub(crate) fn workspace_lane(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<std::sync::Arc<crate::ipc::backend::RemoteWorkspace>> {
        self.workspace_lanes.try_live(workspace)
    }

    /// Register only the project. Return its authoritative ID separately from
    /// the coalesced registry publication.
    pub(crate) fn add_project(
        &self,
        root: std::path::PathBuf,
        request: u64,
        service: ServiceId,
    ) -> Result<ProjectRegistration, String> {
        if self.stop.load(Ordering::Acquire) {
            return Err("The connection worker has stopped".into());
        }
        let (result, receipt) = mpsc::sync_channel(1);
        self.projects
            .try_send(AddProject {
                root,
                request,
                service,
                result,
            })
            .map_err(|_| "A project is already being added; try again shortly".to_owned())?;
        Ok(receipt)
    }

    pub(crate) fn reconnect(&self) -> Result<u64, String> {
        self.submit(None, Action::Connect)
    }

    pub(crate) fn select_with_hints(
        &self,
        key: WorkspaceKey,
        hints: Vec<SessionKey>,
    ) -> Result<u64, String> {
        let next = self.submit(None, |request| Action::Select(request, key, None, hints))?;
        // Navigation invalidates queued file creations before the worker runs.
        self.withdraw_file_create();
        Ok(next)
    }

    /// Invalidate waiting file-create admissions; dispatched originals live on.
    fn withdraw_file_create(&self) {
        if let Some(files) = self.features.files.as_ref() {
            files.withdraw_file_create();
        }
    }

    pub(crate) fn select_provisioned(
        &self,
        key: WorkspaceKey,
        original_request: u64,
        daemon: ServiceId,
        project: octarium_domain::workspace::ProjectId,
    ) -> Result<u64, String> {
        self.submit(Some(original_request), |request| {
            Action::Select(
                request,
                key,
                Some(ProvisionedWorkspace { daemon, project }),
                Vec::new(),
            )
        })
    }

    fn submit(
        &self,
        expected: Option<u64>,
        action: impl FnOnce(u64) -> Action,
    ) -> Result<u64, String> {
        let mut pending = self
            .actions
            .try_lock()
            .map_err(|_| "Connection worker is busy; try the selection again")?;
        let current = self.request.load(Ordering::Acquire);
        if expected.is_some_and(|expected| expected != current) {
            return Err("Workspace selection changed".into());
        }
        let next = current
            .checked_add(1)
            .ok_or("Connection request sequence exhausted")?;
        // Publish the new request before the background worker processes
        // navigation. A stopping worker refuses the advance.
        if self.stop.load(Ordering::Acquire) {
            return Err("The connection worker has stopped".into());
        }
        self.request.store(next, Ordering::Release);
        // A single latest-intent slot coalesces rapid selections. Publish the fence
        // under the same lock, so rejection cannot roll back an already seen intent.
        *pending = Some(action(next));
        drop(pending);
        self.wake_worker();
        Ok(next)
    }

    #[cfg(any(test, feature = "service-tests"))]
    pub(crate) fn select(&self, key: WorkspaceKey) -> Result<u64, String> {
        self.select_with_hints(key, Vec::new())
    }
}

impl Observation {
    pub(super) fn subscribe(workspace: impl Into<Arc<RemoteWorkspace>>) -> Result<Self, Failure> {
        let workspace = workspace.into();
        let daemon_service = workspace.daemon_service_id()?;
        let backend = workspace.backend();
        let service = backend.identity();
        let observer = octarium_ui_workspace::observation::WorkspaceObserver::subscribe(
            &backend,
            workspace.key().clone(),
        )?;
        if let Some(snapshot) = observer.snapshot() {
            validate_snapshot(snapshot, &service, workspace.key())?;
        }
        Ok(Self {
            backend,
            observer,
            service,
            daemon_service,
            initial_hints: None,
            incarnation: 0,
            workspace,
        })
    }

    pub(super) fn snapshot(&self) -> Option<&BackendSnapshot> {
        self.observer.snapshot()
    }
}

impl Worker {
    /// Nonblocking display-only refresh; never reconnect or migrate receipt custody.
    pub(super) fn refresh_server_hostname(&mut self) -> bool {
        let control = if let Some(key) = &self.model.selected {
            self.daemons
                .control_for_backend(&self.backend, &key.backend)
        } else {
            self.backend.control()
        };
        let hostname = match control {
            Ok(control) => match control.server_hostname_snapshot() {
                Some(hostname) => hostname,
                None => return false,
            },
            Err(_) => None,
        };
        if self.model.server_hostname == hostname {
            return false;
        }
        self.model.server_hostname = hostname;
        true
    }

    /// Poll primary/secondary daemon heartbeats, dead-link recovery and multi-daemon state.
    pub(super) fn poll_link_health_and_daemons(
        &mut self,
        primary_health: Option<crate::LinkHealthSnapshot>,
    ) -> bool {
        let active_backend = self
            .model
            .selected
            .as_ref()
            .map(|key| key.backend.clone())
            .or_else(|| {
                self.model
                    .registry_service
                    .as_ref()
                    .map(|service| service.backend.clone())
            });
        let report = self.daemons.poll(
            &mut self.backend,
            primary_health,
            &self.reconnect,
            active_backend.as_ref(),
            &mut self.model,
            self.tasks.waker(),
        );
        let mut changed = report.changed;
        if let Some(observation) = &self.observation {
            let obs_health = observation.workspace.client().link_health();
            if daemons::is_dead_link(Some(obs_health)) {
                observation
                    .workspace
                    .client()
                    .disconnect("Heartbeat probe timed out after 3 consecutive misses");
            }
        }
        if let Some(reason) = report.primary_dead_link {
            let primary_active = self.model.selected.as_ref().is_none_or(|key| {
                self.daemons
                    .primary_backend()
                    .is_some_and(|backend| backend == &key.backend)
            });
            if primary_active {
                self.link_lost(reason);
                self.schedule_reconnect(Instant::now());
                changed = true;
            } else {
                self.backend.disconnect();
                self.daemons.clear_primary_authority();
                self.reconnect.schedule(Instant::now());
                changed = true;
            }
        }
        for (backend, reason) in report.lost_secondary {
            if self
                .model
                .selected
                .as_ref()
                .is_some_and(|key| key.backend == backend)
            {
                self.link_lost(reason);
                changed = true;
            }
        }
        for backend in report.reconnected_secondary {
            if let Some(key) = self
                .model
                .selected
                .clone()
                .filter(|key| key.backend == backend)
                && self.observation.is_none()
                && self.model.status == Status::ObservationUnavailable
            {
                let request = self.model.request;
                if self.request.load(Ordering::Acquire) == request
                    && let Err(error) = self.begin_select(request, key, None, Vec::new())
                {
                    self.report_failure("reconnect", error, Duration::ZERO);
                }
                changed = true;
            }
        }
        changed
    }

    pub(super) fn connect(&mut self, request: u64) -> Result<(), Failure> {
        let reconnecting_primary = self.daemons.primary_backend().is_some()
            || self.model.selected.is_some()
            || self.model.service.is_some()
            || self.has_observed_content;
        let previous_backend = self.daemons.primary_backend().cloned().or_else(|| {
            self.model
                .registry_service
                .as_ref()
                .or(self.model.service.as_ref())
                .map(|service| service.backend.clone())
        });
        let selected_on_secondary = self
            .model
            .selected
            .as_ref()
            .is_some_and(|key| self.daemons.owns_backend(&key.backend));
        let reconnecting = reconnecting_primary && !selected_on_secondary;
        if reconnecting && self.retained_service.is_none() {
            self.retained_service = self.model.service.clone();
        }
        if !selected_on_secondary {
            self.tasks.cancel_where(|_| true);
            {
                let mut outcomes = self.task_outcomes.lock_or_recover();
                outcomes
                    .retain(|outcome| matches!(outcome, TaskOutcome::WorkspacePrewarmed { .. }));
                self.prewarm.cancel_pending(|key, ticket| {
                    outcomes.iter().any(|outcome| matches!(outcome,
                        TaskOutcome::WorkspacePrewarmed { key: completed, ticket: completed_ticket, .. }
                        if key == completed && ticket == *completed_ticket
                    ))
                });
            }
            // Reconnection revokes preparation authority, not original request custody.
            let detach_reason = if reconnecting {
                octarium_ui_runtime::scope::DetachReason::LinkLost
            } else {
                octarium_ui_runtime::scope::DetachReason::Reset
            };
            self.withdraw_workspace_bindings(detach_reason)
                .map_err(Failure::from)?;
            if let Some(mut observation) = self.observation.take() {
                observation.observer.withdraw();
            }
            if !reconnecting {
                self.has_observed_content = false;
            }
        }
        self.backend.disconnect();
        if !selected_on_secondary {
            if reconnecting {
                // Keep the same user-visible workspace and all retained readings.
                // Only link and observation authority are revoked until the new
                // control lane validates the backend.
                self.retained_service = self.model.service.take().or(self.retained_service.take());
                self.model.request = request;
                self.model.connected = false;
                self.model.registry_request = None;
                self.model.error = None;
                self.model.status = Status::Connecting;
                self.publish();
            } else {
                self.model = Snapshot::connecting(request);
                self.publish();
            }
        }
        let registry_service = self.backend.connect_link()?;
        if previous_backend
            .as_ref()
            .is_some_and(|backend| backend != &registry_service.backend)
        {
            self.backend.disconnect();
            return Err(Failure::new(
                crate::logging::FailureCause::Api(octarium_api::ErrorCode::WrongBackend),
                "The daemon endpoint now belongs to a different backend.",
            ));
        }
        let registry = match self.backend.read_initial_registry(&registry_service) {
            Ok(registry) => registry,
            Err(error) => {
                self.backend.disconnect();
                return Err(error);
            }
        };
        if self.stop.load(Ordering::Acquire) {
            self.backend.disconnect();
            return Ok(());
        }
        let primary_hostname = self.backend.server_hostname().flatten();
        self.daemons
            .set_primary_connected(registry_service.clone(), &registry, primary_hostname);
        self.with_workspace_runtime(|worker, ws| {
            let scope_healthy = worker.scope_healthy();
            let mut turn = crate::runtime::lifecycle::WorkerTurn {
                stop: &worker.stop,
                request: &worker.request,
                active_request: worker.model.request,
                scope_healthy,
                tasks: &mut worker.tasks,
                ui_wake: &worker.ui_wake,
            };
            ws.workers_mut().event(
                octarium_ui_runtime::worker::WorkerEvent::Connected,
                &mut turn,
            );
        });
        if selected_on_secondary {
            self.reconnect.clear();
            self.model.reconnect = self.reconnect.snapshot();
            return Ok(());
        }
        self.refresh_server_hostname();
        self.model.registry(&registry_service.backend, &registry);
        self.model.registry_service = Some(registry_service);
        self.model.connected = true;
        self.model.link_health = self.backend.link_health();
        self.model.reconnect = self.reconnect.snapshot();
        if self.request.load(Ordering::Acquire) != request {
            // A newer selection or connect request superseded this attempt while
            // dialing or reading the registry. Keep the validated link/catalog
            // ready for the queued action without advancing stale state.
            return Ok(());
        }
        self.model.registry_request = Some(request);
        if reconnecting {
            if let Some(key) = self
                .model
                .selected
                .clone()
                .filter(|key| self.model.workspaces.iter().any(|row| &row.key == key))
            {
                // Reacquire the same workspace without clearing its retained
                // readings; the new observation replaces them atomically.
                self.begin_select(request, key, None, Vec::new())?;
            } else {
                self.model.selected = None;
                self.model.status = if self.model.workspaces.is_empty() {
                    Status::NoWorkspaces
                } else {
                    Status::SelectWorkspace
                };
                self.reconnect.clear();
                self.model.reconnect = self.reconnect.snapshot();
            }
        } else {
            self.model.status = if self.model.workspaces.is_empty() {
                Status::NoWorkspaces
            } else {
                Status::SelectWorkspace
            };
        }
        crate::logging::worker_ready();
        Ok(())
    }

    pub(super) fn begin_select(
        &mut self,
        request: u64,
        key: WorkspaceKey,
        expected: Option<ProvisionedWorkspace>,
        ui_hints: Vec<SessionKey>,
    ) -> Result<(), Failure> {
        // A reconnect selects the workspace that is already retained. Keeping
        // its rows until the new observation supplies a snapshot is what makes
        // a link failure non-destructive; a different workspace still replaces
        // the scope immediately.
        let retain = retain_readings(
            self.model.selected.as_ref(),
            &key,
            self.model.service.is_some(),
            self.model.connected,
            self.has_observed_content,
        );
        if retain && self.retained_service.is_none() {
            self.retained_service = self.model.service.clone();
        }
        let withdrawing = Instant::now();
        self.tasks
            .cancel_groups(|group| matches!(group, tasks::TaskGroup::Select(_)));
        self.task_outcomes
            .lock_or_recover()
            .retain(|outcome| matches!(outcome, TaskOutcome::WorkspacePrewarmed { .. }));
        // Replace the request authority, not a healthy leased lane still
        // retained by the editor, terminal or an outstanding receipt.
        let detach_reason = if retain {
            octarium_ui_runtime::scope::DetachReason::Reconnect
        } else {
            octarium_ui_runtime::scope::DetachReason::Navigate
        };
        self.withdraw_workspace_bindings(detach_reason)
            .map_err(Failure::from)?;
        if let Some(mut observation) = self.observation.take() {
            observation.observer.withdraw();
        }
        if !retain {
            self.has_observed_content = false;
        }
        crate::logging::workspace_selection(
            request,
            "outgoing_observation",
            "ready",
            withdrawing.elapsed(),
        );
        self.model.request = request;
        self.model.registry_request = None;
        // A newly admitted target is not bound to the outgoing observation.
        self.model.service = None;
        self.model.selected = Some(key.clone());
        self.model.error = None;
        self.model.status = Status::OpeningWorkspace;
        self.publish();
        let selection = self.workspace_lanes.select(key.clone());
        self.retain_content = retain;
        if self.daemons.owns_backend(&key.backend) {
            self.daemons
                .apply_secondary_to_model(&key.backend, &mut self.model);
        } else {
            self.daemons.apply_primary_to_model(&mut self.model);
        }
        let control = self
            .daemons
            .control_for_backend(&self.backend, &key.backend)
            .map_err(|detail| {
                if self.daemons.owns_backend(&key.backend)
                    || self.model.registry_service.is_some()
                    || self.retained_service.is_some()
                    || self.reconnect.next_at.is_some()
                    || self.reconnect.attempts > 0
                    || self.daemons.primary_backend().is_some()
                {
                    Failure::new(
                        crate::logging::FailureCause::Link(
                            crate::InvalidationReason::EndOfStream,
                            None,
                        ),
                        detail,
                    )
                } else {
                    Failure::from(detail)
                }
            })?
            .clone();
        let expected_daemon = control.daemon_service_id()?;
        if expected
            .as_ref()
            .is_some_and(|expected| expected.daemon != expected_daemon)
        {
            return Err("The original daemon service changed".into());
        }
        let hints = ui_hints;
        {
            let scope_healthy = self.scope_healthy();
            self.with_workspace_runtime(|worker, ws| {
                let mut turn = crate::runtime::lifecycle::WorkerTurn {
                    stop: &worker.stop,
                    request: &worker.request,
                    active_request: worker.model.request,
                    scope_healthy,
                    tasks: &mut worker.tasks,
                    ui_wake: &worker.ui_wake,
                };
                ws.workers_mut().event(
                    octarium_ui_runtime::worker::WorkerEvent::SelectStarted {
                        request,
                        workspace: &key,
                    },
                    &mut turn,
                );
            });
        }
        let started = Instant::now();
        let foreground = SelectionRequest {
            request,
            key,
            hints,
        };
        let foreground = if expected.is_none() {
            match self.prewarm.claim(foreground, &expected_daemon, |ready| {
                ready.observation.workspace.invalidation().is_none()
            }) {
                Claim::Ready(foreground, ready) => {
                    crate::logging::workspace_selection(
                        request,
                        "prewarmed_lane",
                        "ready",
                        started.elapsed(),
                    );
                    return self.finish_workspace_observation(
                        foreground,
                        expected_daemon,
                        ready.observation,
                    );
                }
                Claim::Pending => return Ok(()),
                Claim::Miss(foreground) => foreground,
            }
        } else {
            foreground
        };
        // A provisioned selection validates its parent against the registry.
        match selection.from_daemon(expected_daemon, expected.is_some())? {
            Acquisition::Retained(binding) => {
                crate::logging::workspace_selection(
                    request,
                    "retained_lane",
                    "ready",
                    started.elapsed(),
                );
                self.finish_workspace_acquired(foreground, binding)
            }
            Acquisition::Fresh(open) => {
                self.spawn_workspace_acquisition(foreground, open, control, expected);
                Ok(())
            }
        }
    }

    fn spawn_workspace_acquisition(
        &mut self,
        selection: SelectionRequest,
        open: octarium_ui_workspace::WorkspaceOpen,
        control: ClientControl,
        expected: Option<ProvisionedWorkspace>,
    ) {
        let started = Instant::now();
        let acq_outcomes = self.task_outcomes.clone();
        let request = selection.request;
        self.tasks
            .spawn_group(tasks::TaskGroup::Select(request), async move {
                let result = open
                    .acquire_arc(move |key| async move {
                        control
                            .select_workspace_async(
                                key,
                                expected
                                    .as_ref()
                                    .map(|expected| (&expected.daemon, &expected.project)),
                                request,
                                tasks::sleep,
                            )
                            .await
                    })
                    .await
                    .map_err(Failure::from);
                acq_outcomes
                    .lock_or_recover()
                    .push_back(TaskOutcome::WorkspaceAcquired {
                        selection,
                        started,
                        result,
                    });
            });
    }

    fn retry_workspace_acquisition(
        &mut self,
        selection: SelectionRequest,
        daemon: ServiceId,
    ) -> Result<(), Failure> {
        let control = self
            .daemons
            .control_for_backend(&self.backend, &selection.key.backend)?
            .clone();
        let open = self
            .workspace_lanes
            .select(selection.key.clone())
            .fresh_from(daemon);
        self.spawn_workspace_acquisition(selection, open, control, None);
        Ok(())
    }

    pub(super) fn drain_task_outcomes(&mut self) -> bool {
        let mut changed = false;
        loop {
            let outcome = self.task_outcomes.lock_or_recover().pop_front();
            let Some(outcome) = outcome else {
                break;
            };
            match outcome {
                TaskOutcome::WorkspacePrewarmed {
                    key,
                    ticket,
                    daemon,
                    result,
                } => {
                    changed |= self.finish_workspace_prewarm(key, ticket, daemon, result);
                }
                TaskOutcome::WorkspaceAcquired {
                    selection,
                    started,
                    result,
                } => {
                    if !opening(&self.model, &self.request).accepts(&selection) {
                        continue;
                    }
                    match result
                        .and_then(|remote| self.finish_workspace_acquired(selection, remote))
                    {
                        Ok(()) => changed = true,
                        Err(error) => {
                            self.report_failure("select", error, started.elapsed());
                            changed = true;
                        }
                    }
                }
            }
        }
        changed
    }

    fn finish_workspace_acquired(
        &mut self,
        selection: SelectionRequest,
        binding: Binding<RemoteWorkspace>,
    ) -> Result<(), Failure> {
        let (remote, expected_daemon) = binding.validate().map_err(source_failure)?;
        let observation = Observation::subscribe(remote)?;
        self.finish_workspace_observation(selection, expected_daemon, observation)
    }

    fn finish_workspace_observation(
        &mut self,
        selection: SelectionRequest,
        expected_daemon: ServiceId,
        mut observation: Observation,
    ) -> Result<(), Failure> {
        let lease = ObservedLease::validate(
            &observation.workspace,
            &selection,
            &expected_daemon,
            &observation.service,
            observation.snapshot(),
        )
        .map_err(|error| match error {
            ObservationError::Source(error) => source_failure(error),
            ObservationError::Snapshot(error) => error.into(),
        })?;
        let SelectionRequest {
            request,
            key: _,
            hints,
        } = selection;
        let retain = std::mem::take(&mut self.retain_content);
        let snapshot_ready = observation.snapshot().is_some();
        if snapshot_ready {
            self.has_observed_content = true;
        }
        self.model.service = Some(observation.service.clone());
        self.retained_service = None;
        self.observation_incarnation = self
            .observation_incarnation
            .checked_add(1)
            .ok_or("Observation incarnation sequence exhausted")?;
        let incarnation = self.observation_incarnation;
        // Re-admit navigation only after acquisition validated this control
        // bootstrap against the workspace transport, never its observation epoch.
        self.daemons
            .project_registry_for(&expected_daemon, &mut self.model);
        self.model.registry_service = Some(expected_daemon.clone());
        self.model.registry_request = Some(request);
        self.model.connected = true;
        observation.incarnation = incarnation;
        {
            let owner: Arc<dyn std::any::Any + Send + Sync> = observation.workspace.clone();
            let scope_healthy = observation.observer.is_healthy();
            self.with_workspace_runtime(|worker, ws| {
                let attachment = octarium_ui_runtime::scope::ScopeAttachment {
                    request,
                    incarnation,
                    service: &observation.service,
                    daemon_service: &observation.daemon_service,
                    workspace: observation.workspace.key(),
                    root: observation.workspace.workspace_root(),
                    requests: observation.workspace.requests(),
                    owner: &owner,
                    store: worker.presentation.get(),
                    reconnecting: retain,
                    hints: &hints,
                    map_request_error: crate::ipc::backend::map_request_error,
                };
                let mut turn = crate::runtime::lifecycle::WorkerTurn {
                    stop: &worker.stop,
                    request: &worker.request,
                    active_request: worker.model.request,
                    scope_healthy,
                    tasks: &mut worker.tasks,
                    ui_wake: &worker.ui_wake,
                };
                ws.workers_mut().event(
                    octarium_ui_runtime::worker::WorkerEvent::ScopeAttached { scope: &attachment },
                    &mut turn,
                );
                Ok::<(), String>(())
            })
            .map_err(Failure::from)?;
        }
        self.commit_workspace_observation(lease, observation, snapshot_ready, hints);
        Ok(())
    }

    fn commit_workspace_observation(
        &mut self,
        lease: ObservedLease<RemoteWorkspace>,
        mut observation: Observation,
        snapshot_ready: bool,
        hints: Vec<SessionKey>,
    ) {
        // Custody has already moved. Keep the observation for normal withdrawal
        // even if a newer request or a closed lane prevents the reveal.
        if !lease.publish(&self.workspace_lanes, opening(&self.model, &self.request)) {
            self.observation = Some(observation);
            return;
        }
        if snapshot_ready {
            self.reveal_workspace(&mut observation, hints);
        } else {
            observation.initial_hints = Some(hints);
        }
        self.observation = Some(observation);
        // A validated workspace observation is the recovery success boundary;
        // a control-only reconnect must not reset the retry budget.
        self.reconnect.clear();
        self.model.reconnect = self.reconnect.snapshot();
    }

    pub(super) fn reveal_workspace(
        &mut self,
        observation: &mut Observation,
        hints: Vec<SessionKey>,
    ) {
        if !opening(&self.model, &self.request)
            .matches(self.model.request, observation.workspace.key())
            || observation.workspace.invalidation().is_some()
        {
            return;
        }
        {
            let owner: Arc<dyn std::any::Any + Send + Sync> = observation.workspace.clone();
            let scope_healthy = self.scope_healthy();
            self.with_workspace_runtime(|worker, ws| {
                let attachment = octarium_ui_runtime::scope::ScopeAttachment {
                    request: worker.model.request,
                    incarnation: observation.incarnation,
                    service: &observation.service,
                    daemon_service: &observation.daemon_service,
                    workspace: observation.workspace.key(),
                    root: observation.workspace.workspace_root(),
                    requests: observation.workspace.requests(),
                    owner: &owner,
                    store: worker.presentation.get(),
                    reconnecting: false,
                    hints: &hints,
                    map_request_error: crate::ipc::backend::map_request_error,
                };
                let mut turn = crate::runtime::lifecycle::WorkerTurn {
                    stop: &worker.stop,
                    request: &worker.request,
                    active_request: worker.model.request,
                    scope_healthy,
                    tasks: &mut worker.tasks,
                    ui_wake: &worker.ui_wake,
                };
                ws.workers_mut().event(
                    octarium_ui_runtime::worker::WorkerEvent::ScopeRevealed { scope: &attachment },
                    &mut turn,
                );
            });
        }
        self.model.status = Status::Observing;
    }

    /// One chosen project root per turn: register it and publish the refreshed
    /// registry. A failure is reported once and never retried.
    pub(super) fn add_projects(&mut self) -> bool {
        let Ok(AddProject {
            root,
            request,
            service,
            result,
        }) = self.project_roots.try_recv()
        else {
            return false;
        };
        if !self.current_registry(request, &service) {
            let _ = result.try_send(Err(
                "The project registry changed before registration".into()
            ));
            return false;
        }
        let added = self
            .add_project(&root, request, &service)
            .map_err(|error| format!("Could not add {}: {error}", root.display()));
        let changed = added.is_ok();
        let _ = result.try_send(added);
        changed
    }

    /// Validate and register the project without provisioning a workspace.
    fn add_project(
        &mut self,
        root: &std::path::Path,
        request: u64,
        service: &ServiceId,
    ) -> Result<ProjectId, String> {
        let control = self.daemons.control_for_service(&self.backend, service)?;
        let (project, registry) =
            octarium_ui_workspace::registry::register_project(control, service, root, || {
                !self.stop.load(Ordering::Acquire) && self.current_registry(request, service)
            })?;
        if self.daemons.update_registry_for(service, &registry)
            && self.model.registry_service.as_ref() == Some(service)
        {
            self.model.registry(&service.backend, &registry);
        }
        self.model.error = None;
        if self.model.status != Status::Observing {
            self.model.status = Status::ProjectAdded(project.display_name);
        }
        Ok(project.id)
    }
}

fn opening<'a>(model: &'a Snapshot, request: &AtomicU64) -> Opening<'a> {
    Opening {
        admitted_request: request.load(Ordering::Acquire),
        worker_request: model.request,
        target: model
            .selected
            .as_ref()
            .filter(|_| model.status == Status::OpeningWorkspace),
    }
}

fn source_failure<E: Into<Failure>>(error: SourceError<E>) -> Failure {
    match error {
        SourceError::Lease(error) => error.into(),
        SourceError::Changed => Failure::new(
            crate::logging::FailureCause::Link(
                crate::InvalidationReason::StaleEpoch,
                Some(octarium_api::ErrorCode::StaleService),
            ),
            "Daemon service changed. Reconnect explicitly.",
        ),
    }
}
