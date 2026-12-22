//! Control link dial, reconnect recovery, and primary/secondary health polling.

use std::{
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use octarium_api::BackendSnapshot;
use octarium_sync::PoisonExt;
use octarium_ui_workspace::{
    selection::validate_snapshot,
    snapshot::{Snapshot, Status},
};

use crate::{
    ipc::backend::RemoteWorkspace,
    runtime::{Observation, TaskOutcome, Worker, daemons, failure::Failure},
};

impl Observation {
    pub(in crate::runtime) fn subscribe(
        workspace: impl Into<Arc<RemoteWorkspace>>,
    ) -> Result<Self, Failure> {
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

    pub(in crate::runtime) fn snapshot(&self) -> Option<&BackendSnapshot> {
        self.observer.snapshot()
    }
}

impl Worker {
    /// Nonblocking display-only refresh; never reconnect or migrate receipt custody.
    pub(in crate::runtime) fn refresh_server_hostname(&mut self) -> bool {
        let active_backend = self
            .model
            .selected
            .as_ref()
            .map(|key| &key.backend)
            .or_else(|| {
                self.model
                    .registry_service
                    .as_ref()
                    .map(|service| &service.backend)
            });
        let control = match active_backend {
            Some(backend) if self.daemons.owns_backend(backend) => {
                self.daemons.control_for_backend(&self.backend, backend)
            }
            Some(backend) => self
                .daemons
                .control_for_backend(&self.backend, backend)
                .or_else(|_| {
                    if self.daemons.primary_backend().is_none() && self.model.selected.is_none() {
                        self.backend.control()
                    } else {
                        Err("Daemon connection unavailable")
                    }
                }),
            None => self.backend.control(),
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
    pub(in crate::runtime) fn poll_link_health_and_daemons(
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
            self.activity,
            &self.policy,
            &mut self.model,
            self.tasks.waker(),
        );
        let mut changed = report.changed;
        self.surface_mutations
            .sync_backends(self.daemons.surface_capable_requests(&self.backend));
        if let Some(health) = primary_health
            && health.wake_verified_seq > self.primary_wake_verified_seq
        {
            self.primary_wake_verified_seq = health.wake_verified_seq;
            self.maybe_emit_revalidate(
                octarium_ui_core::runtime::activity::RevalidateReason::LinkVerified,
            );
        }
        if !report.wake_verified_backends.is_empty() {
            self.maybe_emit_revalidate(
                octarium_ui_core::runtime::activity::RevalidateReason::LinkVerified,
            );
        }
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
                || (self.model.selected.is_none()
                    && self
                        .model
                        .registry_service
                        .as_ref()
                        .is_some_and(|service| service.backend == backend))
            {
                self.link_lost(reason);
                changed = true;
            }
        }
        if !report.reconnected_secondary.is_empty() {
            self.model.revalidate_seq = self.model.revalidate_seq.wrapping_add(1);
            changed = true;
        }
        for backend in report.reconnected_secondary {
            if let Some(key) = self
                .model
                .selected
                .clone()
                .filter(|key| key.backend == backend)
                && self.observation.is_none()
                && matches!(
                    self.model.status,
                    Status::ObservationUnavailable | Status::OpeningWorkspace
                )
            {
                let request = self.model.request;
                if self.request.load(Ordering::Acquire) == request
                    && let Err(error) =
                        self.begin_select(request, key, None, self.retained_hints.clone())
                {
                    self.report_failure("reconnect", error, Duration::ZERO);
                }
                changed = true;
            } else if self.model.selected.is_none()
                && !self.model.connected
                && self
                    .daemons
                    .apply_secondary_to_model(&backend, &mut self.model)
            {
                self.model.connected = true;
                self.model.error = None;
                self.model.registry_request = Some(self.model.request);
                self.model.status = if self.model.workspaces.is_empty() {
                    Status::NoWorkspaces
                } else {
                    Status::SelectWorkspace
                };
                changed = true;
            }
        }
        changed
    }

    pub(in crate::runtime) fn connect(&mut self, request: u64) -> Result<(), Failure> {
        let reconnecting_primary = self.daemons.last_primary_backend().is_some()
            || self.model.selected.is_some()
            || self.model.service.is_some()
            || self.has_observed_content;
        let previous_backend = self.daemons.last_primary_backend().cloned();
        let secondary_active = self
            .model
            .selected
            .as_ref()
            .is_some_and(|key| self.daemons.owns_backend(&key.backend))
            || (self.model.selected.is_none()
                && self
                    .model
                    .registry_service
                    .as_ref()
                    .is_some_and(|service| self.daemons.owns_backend(&service.backend)));
        let reconnecting = reconnecting_primary && !secondary_active;
        if reconnecting && self.retained_service.is_none() {
            self.retained_service = self.model.service.clone();
        }
        if !secondary_active {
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
                octarium_ui_core::runtime::scope::DetachReason::LinkLost
            } else {
                octarium_ui_core::runtime::scope::DetachReason::Reset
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
        if !secondary_active {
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
                let daemons = std::mem::take(&mut self.model.daemons);
                self.model = Snapshot::connecting(request);
                self.model.daemons = daemons;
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
        if reconnecting {
            self.model.revalidate_seq = self.model.revalidate_seq.wrapping_add(1);
        }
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
                octarium_ui_core::runtime::worker::WorkerEvent::Connected,
                &mut turn,
            );
        });
        if secondary_active {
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
                self.begin_select(request, key, None, self.retained_hints.clone())?;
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
}
