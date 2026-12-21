//! Workspace acquisition, observation validation, and scope attachment/reveal flow.

use std::{sync::Arc, time::Instant};

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_sync::PoisonExt;
use octarium_ui_core::runtime::tasks;
use octarium_ui_workspace::{
    Acquisition, Binding, ObservationError,
    prewarm::Claim,
    selection::{ObservedLease, SelectionRequest, retain_readings},
    snapshot::Status,
};

use super::{opening, source_failure};
use crate::{
    ipc::{ClientControl, backend::RemoteWorkspace},
    runtime::{
        Observation, TaskOutcome, Worker, connection::ProvisionedWorkspace, failure::Failure,
    },
};

impl Worker {
    pub(in crate::runtime) fn begin_select(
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
            octarium_ui_core::runtime::scope::DetachReason::Reconnect
        } else {
            octarium_ui_core::runtime::scope::DetachReason::Navigate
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
        let control = match self
            .daemons
            .control_for_backend(&self.backend, &key.backend)
            .cloned()
        {
            Ok(control) => control,
            Err(detail) => {
                if self.daemons.owns_backend(&key.backend) {
                    self.daemons.probe_backend_now(&key.backend);
                }
                let is_link = self.daemons.owns_backend(&key.backend)
                    || self.model.registry_service.is_some()
                    || self.retained_service.is_some()
                    || self.reconnect.next_at.is_some()
                    || self.reconnect.attempts > 0
                    || self.daemons.primary_backend().is_some();
                return Err(if is_link {
                    Failure::new(
                        crate::logging::FailureCause::Link(
                            crate::InvalidationReason::EndOfStream,
                            None,
                        ),
                        detail,
                    )
                } else {
                    Failure::from(detail)
                });
            }
        };
        let expected_daemon = control.daemon_service_id()?;
        if expected
            .as_ref()
            .is_some_and(|expected| expected.daemon != expected_daemon)
        {
            return Err("The original daemon service changed".into());
        }
        if !retain || !ui_hints.is_empty() {
            self.retained_hints = ui_hints.clone();
        }
        let hints = if ui_hints.is_empty() && retain {
            self.retained_hints.clone()
        } else {
            ui_hints
        };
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
                    octarium_ui_core::runtime::worker::WorkerEvent::SelectStarted {
                        request,
                        workspace: &key,
                        control: &control,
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

    pub(in crate::runtime) fn retry_workspace_acquisition(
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

    pub(in crate::runtime) fn drain_task_outcomes(&mut self) -> bool {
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

    pub(super) fn finish_workspace_observation(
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
                let attachment = octarium_ui_core::runtime::scope::ScopeAttachment {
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
                    octarium_ui_core::runtime::worker::WorkerEvent::ScopeAttached {
                        scope: &attachment,
                    },
                    &mut turn,
                );
                Ok::<(), String>(())
            })
            .map_err(Failure::from)?;
        }
        self.commit_workspace_observation(lease, observation, snapshot_ready, hints);
        Ok(())
    }

    pub(super) fn commit_workspace_observation(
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
        if self.retained_hints.is_empty() {
            self.retained_hints = observation.workspace.cached_session_keys();
        }
        self.observation = Some(observation);
        // A validated workspace observation is the recovery success boundary;
        // a control-only reconnect must not reset the retry budget.
        self.reconnect.clear();
        self.observation_retry.clear();
        self.model.reconnect = self.reconnect.snapshot();
    }

    pub(in crate::runtime) fn reveal_workspace(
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
                let attachment = octarium_ui_core::runtime::scope::ScopeAttachment {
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
                    octarium_ui_core::runtime::worker::WorkerEvent::ScopeRevealed {
                        scope: &attachment,
                    },
                    &mut turn,
                );
            });
        }
        self.model.status = Status::Observing;
    }
}
