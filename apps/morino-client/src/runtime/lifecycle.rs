//! Worker startup, plugin composition, polling and bounded shutdown.

use std::{
    any::Any,
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use morino_domain::settings::locale::SupportedLocale;
use morino_sync::PoisonExt;
use morino_ui_core::{
    self as ui_core,
    runtime::{
        activity::{
            ClientActivityMode, NetworkKind, PlatformSignal, PlatformSyncPolicy, RevalidateReason,
        },
        clock::SleepGapDetector,
        reconnect::ReconnectState,
        scope::{ScopeAttachment, WorkspaceCatalog, WorkspaceLocation},
        tasks,
        tasks::FeatureTasks,
        worker::{RuntimeEnv, WorkerEvent, WorkerHost},
    },
};
use morino_ui_workspace::{
    WorkspaceOwner,
    snapshot::{self, Latest, Snapshot, Status},
    workers::WorkspaceWorkers,
};
use tokio::sync::Notify;

use crate::{
    daemon::ProfileId,
    ipc::surface::SurfaceMutationSender,
    management::LocalProfile,
    runtime::{
        DAEMON_DISCONNECTED, POLL_INTERVAL, Worker, WorkspaceRuntime,
        connection::{Action, ClientInstaller, Connection, FeatureOwner},
        daemons,
        failure::Failure,
        workspace::backend::BackendOwner,
    },
};

impl Connection {
    pub(crate) fn start(
        profile: LocalProfile,
        startup_profile: Option<ProfileId>,
        local_ready: Arc<AtomicBool>,
        installer: ClientInstaller,
    ) -> std::io::Result<Self> {
        let paths = morino_paths::UserPaths::discover();
        let client_directory = crate::persistence::preferences::client_directory();
        let profiles_directory = crate::persistence::preferences::hosts_directory();
        let credentials_directory = paths.paired_credentials();
        Self::start_with_paths(
            profile,
            client_directory,
            profiles_directory,
            credentials_directory,
            startup_profile,
            local_ready,
            installer,
        )
    }

    #[cfg(feature = "service-tests")]
    pub(crate) fn start_in(
        profile: LocalProfile,
        client_directory: PathBuf,
        local_ready: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        Self::start_in_with(
            profile,
            client_directory,
            local_ready,
            Box::new(|_, _, _| Ok(())),
        )
    }

    #[cfg(any(test, feature = "service-tests"))]
    pub(crate) fn start_in_with(
        profile: LocalProfile,
        client_directory: PathBuf,
        local_ready: Arc<AtomicBool>,
        installer: ClientInstaller,
    ) -> std::io::Result<Self> {
        Self::start_with_profile(profile, client_directory, None, local_ready, installer)
    }

    #[cfg(any(test, feature = "service-tests"))]
    pub(crate) fn start_with_profile(
        profile: LocalProfile,
        client_directory: PathBuf,
        startup_profile: Option<ProfileId>,
        local_ready: Arc<AtomicBool>,
        installer: ClientInstaller,
    ) -> std::io::Result<Self> {
        let profiles_directory = client_directory.join("hosts");
        let credentials_directory = client_directory.join("paired-credentials");
        Self::start_with_paths(
            profile,
            client_directory,
            profiles_directory,
            credentials_directory,
            startup_profile,
            local_ready,
            installer,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_with_paths(
        profile: LocalProfile,
        client_directory: PathBuf,
        profiles_directory: PathBuf,
        credentials_directory: PathBuf,
        startup_profile: Option<ProfileId>,
        local_ready: Arc<AtomicBool>,
        installer: ClientInstaller,
    ) -> std::io::Result<Self> {
        let backend = BackendOwner::new_in(
            profile,
            client_directory.clone(),
            profiles_directory,
            credentials_directory,
        );
        Self::start_worker(
            backend,
            client_directory,
            startup_profile,
            local_ready,
            installer,
        )
    }

    #[cfg(test)]
    pub(crate) fn start_with_connector(
        connector: Arc<dyn crate::ipc::BusinessConnector>,
        client_directory: PathBuf,
    ) -> std::io::Result<Self> {
        let backend = BackendOwner::new_with_connector(connector, client_directory.clone());
        Self::start_worker(
            backend,
            client_directory,
            None,
            Arc::new(AtomicBool::new(true)),
            Box::new(|_, _, _| Ok(())),
        )
    }

    fn start_worker(
        backend: BackendOwner,
        client_directory: PathBuf,
        startup_profile: Option<ProfileId>,
        local_ready: Arc<AtomicBool>,
        installer: ClientInstaller,
    ) -> std::io::Result<Self> {
        let presentation = Arc::new(OnceLock::new());
        let worker_presentation = presentation.clone();
        let prewarm_window_ready = Arc::new(AtomicBool::new(false));
        let worker_prewarm_window_ready = prewarm_window_ready.clone();
        let actions = Arc::new(Mutex::new(None));
        let pending = actions.clone();
        let platform_signals = Arc::new(Mutex::new(VecDeque::new()));
        let worker_platform_signals = platform_signals.clone();
        let bg_epoch = Arc::new(AtomicU64::new(0));
        let worker_bg_epoch = bg_epoch.clone();
        let clock: Arc<dyn crate::runtime::RuntimeClock> = Arc::new(crate::runtime::SystemClock);
        let latest = Arc::new(Mutex::new(Latest::default()));
        let ui_wake = latest.lock_or_recover().model_wake.clone();
        let request = Arc::new(AtomicU64::new(1));
        let stop = Arc::new(AtomicBool::new(false));
        let mailbox = latest.clone();
        let current = request.clone();
        let stopping = stop.clone();
        let locale = Arc::new(Mutex::new(SupportedLocale::default()));
        let worker_locale = locale.clone();
        let workspace_lanes = Arc::new(WorkspaceOwner::default());
        let worker_workspace_lanes = workspace_lanes.clone();
        let surface_mutations = Arc::new(SurfaceMutationSender::default());
        let worker_surface_mutations = surface_mutations.clone();
        let (panes, pane_intents) = mpsc::sync_channel(16);
        let (projects, project_roots) = mpsc::sync_channel(2);
        let worker_notify = Arc::new(Notify::new());
        let worker_task_notify = worker_notify.clone();
        let env = RuntimeEnv {
            request: request.clone(),
            stop: stop.clone(),
            worker_notify: worker_notify.clone(),
            ui_wake: ui_wake.clone(),
            client_directory,
        };
        let mut owner = FeatureOwner::default();
        let mut workers = WorkspaceWorkers::default();
        {
            let _guard = crate::async_runtime::runtime().enter();
            installer(&env, &mut owner, &mut workers)?;
        }
        let (workspace_handle, workspace_runtime) = WorkspaceRuntime::install(&env, workers);
        owner.workspace = Some(workspace_handle);
        let features = Arc::new(owner);
        crate::async_runtime::spawn(async move {
            // Even explicit reconnect/project intents wait for the App to
            // apply all local settings. Teardown never opens a connection.
            while !local_ready.load(Ordering::Acquire) {
                if stopping.load(Ordering::Acquire) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(4)).await;
            }
            if stopping.load(Ordering::Acquire) {
                return;
            }
            Worker {
                backend,
                daemons: daemons::DaemonPool::with_startup_profile(startup_profile),
                actions: pending,
                platform_signals: worker_platform_signals,
                bg_epoch: worker_bg_epoch,
                background_generation: 0,
                background_state: crate::runtime::BackgroundLifecycle::Foreground,
                background_readonly: false,
                clock: clock.clone(),
                latest: mailbox,
                ui_wake,
                request: current,
                stop: stopping,
                observation: None,
                observation_incarnation: 0,
                has_observed_content: false,
                model: Snapshot::connecting(1),
                reconnect: ReconnectState::default(),
                observation_retry: ReconnectState::default(),
                policy: PlatformSyncPolicy::current(),
                activity: ClientActivityMode::ForegroundActive,
                last_ui_activity: ClientActivityMode::ForegroundActive,
                sleep_detector: SleepGapDetector::with_sample(clock.sample()),
                away_since: None,
                last_revalidate: None,
                last_network: None,
                recovery_started: None,
                primary_wake_verified_seq: 0,
                retained_hints: Vec::new(),
                retained_service: None,
                retain_content: false,
                pane_intents,
                project_roots,
                workspace_runtime: Some(workspace_runtime),
                workspace_lanes: worker_workspace_lanes,
                surface_mutations: worker_surface_mutations,
                locale: worker_locale,
                locale_applied: SupportedLocale::default(),
                presentation: worker_presentation,
                tasks: tasks::TaskRunner::new(worker_task_notify),
                task_outcomes: Arc::default(),
                prewarm: Default::default(),
                prewarm_window_ready: worker_prewarm_window_ready,
            }
            .run()
            .await;
        });
        Ok(Self {
            prewarm_window_ready,
            worker_notify,
            presentation,
            workspace_lanes,
            surface_mutations,
            actions,
            platform_signals,
            bg_epoch,
            latest,
            request,
            stop,
            locale,
            panes,
            features,
            #[cfg(test)]
            registry_refreshes: Default::default(),
            projects,
        })
    }

    #[cfg(any(test, feature = "service-tests"))]
    pub(crate) fn start_isolated(
        socket: PathBuf,
        client_directory: PathBuf,
    ) -> std::io::Result<Self> {
        Self::start_isolated_with(socket, client_directory, Box::new(|_, _, _| Ok(())))
    }

    #[cfg(any(test, feature = "service-tests"))]
    pub(crate) fn start_isolated_with(
        socket: PathBuf,
        client_directory: PathBuf,
        installer: ClientInstaller,
    ) -> std::io::Result<Self> {
        Self::start_in_with(
            LocalProfile::attach(socket),
            client_directory,
            Arc::new(AtomicBool::new(true)),
            installer,
        )
    }

    pub(crate) fn take(&self) -> Option<Snapshot> {
        self.latest.try_lock().ok()?.take()
    }

    pub(crate) fn model_wake(&self) -> Arc<Notify> {
        self.latest.lock_or_recover().model_wake.clone()
    }

    pub(crate) fn stop(&self) {
        // Stopping is navigation out of every scope: queued file creations
        // must not execute afterwards.
        if let Some(files) = self.features.files.as_ref() {
            files.withdraw_file_create();
        }
        self.stop.store(true, Ordering::Release);
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Worker {
    pub(super) fn publish(&mut self) {
        if !self.stop.load(Ordering::Acquire)
            && self.request.load(Ordering::Acquire) == self.model.request
        {
            let model = self.model.clone();
            let model_wake = {
                let mut latest = self.latest.lock_or_recover();
                latest.publish(model);
                latest.model_wake.clone()
            };
            model_wake.notify_one();
        }
    }

    pub(super) fn scope_healthy(&self) -> bool {
        self.model.connected
            && self
                .observation
                .as_ref()
                .is_some_and(|observation| observation.observer.is_healthy())
    }

    #[cfg(test)]
    pub(super) fn poll_features(&mut self) -> bool {
        let scope_healthy = self.scope_healthy();
        self.with_workspace_runtime(|worker, ws| {
            let mut turn = WorkerTurn {
                stop: &worker.stop,
                request: &worker.request,
                active_request: worker.model.request,
                scope_healthy,
                tasks: &mut worker.tasks,
                ui_wake: &worker.ui_wake,
            };
            ws.workers_mut().poll(&mut turn)
        })
    }

    /// Revoke authority that belonged to the failed physical link while
    /// retaining the last authoritative readings.
    pub(super) fn withdraw_workspace_bindings_with(
        &mut self,
        workers: &mut WorkspaceWorkers,
        reason: ui_core::runtime::scope::DetachReason,
    ) -> Result<(), String> {
        let Some(observation) = self.observation.as_ref() else {
            return Ok(());
        };
        let owner: Arc<dyn Any + Send + Sync> = observation.workspace.clone();
        let attachment = ScopeAttachment {
            request: self.model.request,
            incarnation: observation.incarnation,
            service: &observation.service,
            daemon_service: &observation.daemon_service,
            workspace: observation.workspace.key(),
            root: observation.workspace.workspace_root(),
            requests: observation.workspace.requests(),
            owner: &owner,
            store: self.presentation.get(),
            reconnecting: matches!(reason, ui_core::runtime::scope::DetachReason::Reconnect),
            hints: &(),
            map_request_error: crate::ipc::backend::map_request_error,
        };
        let scope_healthy = self.scope_healthy();
        let mut turn = WorkerTurn {
            stop: &self.stop,
            request: &self.request,
            active_request: self.model.request,
            scope_healthy,
            tasks: &mut self.tasks,
            ui_wake: &self.ui_wake,
        };
        workers.event(
            WorkerEvent::ScopeDetached {
                scope: &attachment,
                reason: match reason {
                    ui_core::runtime::scope::DetachReason::Shutdown => {
                        ui_core::runtime::worker::DetachReason::Stopped
                    }
                    ui_core::runtime::scope::DetachReason::Navigate => {
                        ui_core::runtime::worker::DetachReason::Unselected
                    }
                    ui_core::runtime::scope::DetachReason::LinkLost => {
                        ui_core::runtime::worker::DetachReason::LinkLost
                    }
                    ui_core::runtime::scope::DetachReason::Reconnect => {
                        ui_core::runtime::worker::DetachReason::Reconnect
                    }
                    ui_core::runtime::scope::DetachReason::Released => {
                        ui_core::runtime::worker::DetachReason::Released
                    }
                    ui_core::runtime::scope::DetachReason::Reset => {
                        ui_core::runtime::worker::DetachReason::Reset
                    }
                    ui_core::runtime::scope::DetachReason::Parked => {
                        ui_core::runtime::worker::DetachReason::Parked
                    }
                },
            },
            &mut turn,
        );
        Ok(())
    }

    pub(super) fn withdraw_workspace_bindings(
        &mut self,
        reason: ui_core::runtime::scope::DetachReason,
    ) -> Result<(), String> {
        self.with_workspace_runtime(|worker, ws| {
            worker.withdraw_workspace_bindings_with(ws.workers_mut(), reason)
        })
    }

    fn capture_retained_hints(&mut self) {
        if let Some(observation) = &self.observation {
            let keys = observation.workspace.cached_session_keys();
            if !keys.is_empty() {
                self.retained_hints = keys;
            }
        }
    }

    fn withdraw_link_authority(&mut self, reason: ui_core::runtime::scope::DetachReason) {
        let _ = self.withdraw_workspace_bindings(reason);
        self.retain_content = false;
        self.workspace_lanes.prune();
        if let Some(mut observation) = self.observation.take() {
            observation.observer.withdraw();
        }
    }

    fn fail(&mut self, error: String) {
        self.observation_retry.clear();
        self.withdraw_link_authority(ui_core::runtime::scope::DetachReason::LinkLost);
        self.model.error = Some(error);
        self.model.service = None;
        self.model.registry_service = None;
        self.model.registry_request = None;
        // A connection or observation failure is not an authoritative removal.
        self.model.status = Status::ObservationUnavailable;
        self.daemons
            .sync_rows_into(&self.backend, &self.reconnect, &mut self.model);
        self.publish();
    }

    fn release(&mut self, error: String) {
        self.observation_retry.clear();
        self.retained_hints.clear();
        self.withdraw_link_authority(ui_core::runtime::scope::DetachReason::Released);
        self.has_observed_content = false;
        self.retained_service = None;
        self.reconnect.clear();
        self.model.reconnect = self.reconnect.snapshot();
        if let Some(backend) = self
            .model
            .selected
            .as_ref()
            .map(|key| key.backend.clone())
            .filter(|backend| self.daemons.owns_backend(backend))
            .or_else(|| {
                self.model
                    .selected
                    .is_none()
                    .then(|| {
                        self.model
                            .registry_service
                            .as_ref()
                            .map(|s| s.backend.clone())
                    })
                    .flatten()
                    .filter(|backend| self.daemons.owns_backend(backend))
            })
        {
            self.daemons
                .mark_secondary_link_lost(&backend, error.clone());
        } else {
            self.daemons.clear_primary_authority();
            self.daemons.set_primary_error(Some(error.clone()));
        }
        self.model.error = Some(error);
        self.model.service = None;
        self.model.registry_service = None;
        self.model.registry_request = None;
        self.model.status = Status::ObservationUnavailable;
        self.publish();
    }

    /// The physical link is gone. Keep the selected workspace, registry,
    /// service identity and all retained readings so the UI can render a stale
    /// but complete view while recovery runs.
    pub(super) fn link_lost(&mut self, error: String) {
        if self.retained_service.is_none() {
            self.retained_service = self.model.service.clone();
        }
        self.capture_retained_hints();
        self.observation_retry.clear();
        self.withdraw_link_authority(ui_core::runtime::scope::DetachReason::LinkLost);
        if self.selected_is_secondary() {
            if let Some(key) = &self.model.selected {
                self.daemons
                    .mark_secondary_link_lost(&key.backend, error.clone());
            }
        } else {
            self.backend.disconnect();
            self.daemons.clear_primary_authority();
            self.daemons.set_primary_error(Some(error.clone()));
        }
        self.model.error = Some(error);
        self.model.connected = false;
        self.model.status = Status::ObservationUnavailable;
        self.daemons
            .sync_rows_into(&self.backend, &self.reconnect, &mut self.model);
        self.publish();
    }

    pub(super) fn detach_startup_profile(&mut self) {
        let active = self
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
        let on_secondary = active.is_some_and(|backend| self.daemons.owns_backend(backend));
        self.daemons.detach_startup_profile(&mut self.backend);
        self.reconnect.clear();
        if !on_secondary {
            self.model.reconnect = self.reconnect.snapshot();
            self.model.link_health = None;
            self.model.server_hostname = None;
            self.model.registry_version = None;
            self.model.projects.clear();
            self.model.workspaces.clear();
            self.disconnect_selected_daemon();
        }
    }

    pub(super) fn disconnect_selected_daemon(&mut self) {
        self.tasks
            .cancel_groups(|group| matches!(group, tasks::TaskGroup::Select(_)));
        self.task_outcomes.lock_or_recover().clear();
        self.model.connected = false;
        self.model.registry_request = None;
        self.model.registry_service = None;
        self.observation_lost(DAEMON_DISCONNECTED.into());
        self.observation_retry.clear();
    }

    /// The control link may still be alive; only this workspace observation is
    /// unavailable. Navigation and retained readings stay visible.
    pub(super) fn observation_lost(&mut self, error: String) {
        if self.retained_service.is_none() {
            self.retained_service = self.model.service.clone();
        }
        self.capture_retained_hints();
        self.withdraw_link_authority(ui_core::runtime::scope::DetachReason::LinkLost);
        self.model.error = Some(error);
        self.model.service = None;
        self.model.status = Status::ObservationUnavailable;
        if !self.stop.load(Ordering::Acquire) && self.model.selected.is_some() {
            self.observation_retry.schedule_keepalive(Instant::now());
        }
        self.publish();
    }

    fn selected_is_secondary(&self) -> bool {
        self.model
            .selected
            .as_ref()
            .is_some_and(|key| self.daemons.owns_backend(&key.backend))
    }

    fn control_link_closed(&self) -> bool {
        let control = if let Some(key) = &self.model.selected {
            self.daemons
                .control_for_backend(&self.backend, &key.backend)
        } else {
            self.backend.control()
        };
        control.is_ok_and(|control| control.client().closed_reason().is_some())
    }

    pub(super) fn schedule_reconnect(&mut self, now: Instant) {
        if self.stop.load(Ordering::Acquire) {
            return;
        }
        if self.selected_is_secondary() {
            return;
        }
        if self.model.registry_service.is_none() && self.model.service.is_none() {
            return;
        }
        self.reconnect.schedule(now);
        self.model.reconnect = self.reconnect.snapshot();
    }

    /// One due recovery attempt. Reuses the current workspace request: the
    /// user's selection did not change, only the physical link did.
    fn maybe_reconnect(&mut self) -> bool {
        if self.stop.load(Ordering::Acquire) {
            return false;
        }
        if cfg!(any(target_os = "ios", target_os = "android")) {
            self.reconnect.clear();
            self.model.reconnect = self.reconnect.snapshot();
            return false;
        }
        if !self.reconnect.take_due(Instant::now()) {
            return false;
        }
        self.model.reconnect = self.reconnect.snapshot();
        let started = Instant::now();
        let request = self.model.request;
        match self.connect(request) {
            Ok(()) => {}
            Err(error) => {
                let cause = error.cause;
                let detail = error.detail;
                crate::logging::worker_failed(
                    "reconnect",
                    cause,
                    self.model
                        .service
                        .as_ref()
                        .or(self.model.registry_service.as_ref()),
                    self.model.selected.as_ref(),
                    request,
                    started.elapsed(),
                );
                if cause.is_link() {
                    self.link_lost(detail);
                    self.schedule_reconnect(Instant::now());
                } else if matches!(
                    cause,
                    crate::logging::FailureCause::Observation(_)
                        | crate::logging::FailureCause::Link(
                            crate::InvalidationReason::ObservationFailed,
                            _,
                        )
                ) {
                    if self.control_link_closed() {
                        self.link_lost(detail);
                        self.schedule_reconnect(Instant::now());
                    } else {
                        self.observation_lost(detail);
                    }
                } else {
                    self.reconnect.exhausted = true;
                    self.model.reconnect = self.reconnect.snapshot();
                    self.daemons.set_primary_error(Some(detail.clone()));
                    self.model.error = Some(detail);
                    self.model.status = Status::ObservationUnavailable;
                    self.publish();
                }
            }
        }
        true
    }

    fn maybe_reacquire_observation(&mut self) -> bool {
        if self.stop.load(Ordering::Acquire)
            || self.observation.is_some()
            || self.model.status != Status::ObservationUnavailable
            || !self.observation_retry.take_due(Instant::now())
        {
            return false;
        }
        let Some(key) = self.model.selected.clone() else {
            return false;
        };
        let request = self.model.request;
        if self.request.load(Ordering::Acquire) != request {
            return false;
        }
        let control_live = self
            .daemons
            .control_for_backend(&self.backend, &key.backend)
            .is_ok_and(|control| control.client().closed_reason().is_none());
        if control_live {
            let started = Instant::now();
            if let Err(error) = self.begin_select(request, key, None, self.retained_hints.clone()) {
                self.report_failure("reacquire", error, started.elapsed());
            }
        } else {
            self.link_lost(DAEMON_DISCONNECTED.into());
            self.schedule_reconnect(Instant::now());
        }
        true
    }

    pub(super) fn report_failure(
        &mut self,
        stage: &'static str,
        error: Failure,
        elapsed: Duration,
    ) {
        // Capture the exact source before fail() withdraws and retires owners.
        let service = self
            .observation
            .as_ref()
            .map(|owner| &owner.service)
            .or(self.model.service.as_ref())
            .or(self.model.registry_service.as_ref());
        crate::logging::worker_failed(
            stage,
            error.cause,
            service,
            self.model.selected.as_ref(),
            self.model.request,
            elapsed,
        );
        let cause = error.cause;
        let detail = error.detail;
        match cause {
            crate::logging::FailureCause::Released => self.release(detail),
            crate::logging::FailureCause::Observation(_)
            | crate::logging::FailureCause::Link(crate::InvalidationReason::ObservationFailed, _) => {
                if self.control_link_closed() {
                    self.link_lost(detail);
                    self.schedule_reconnect(Instant::now());
                } else {
                    self.observation_lost(detail);
                }
            }
            cause if cause.is_link() => {
                self.link_lost(detail);
                self.schedule_reconnect(Instant::now());
            }
            _ => self.fail(detail),
        }
    }

    fn dispatch_worker_event(&mut self, event: WorkerEvent<'_>) {
        let scope_healthy = self.scope_healthy();
        self.with_workspace_runtime(|worker, ws| {
            let mut turn = WorkerTurn {
                stop: &worker.stop,
                request: &worker.request,
                active_request: worker.model.request,
                scope_healthy,
                tasks: &mut worker.tasks,
                ui_wake: &worker.ui_wake,
            };
            ws.workers_mut().event(event, &mut turn);
        });
    }

    pub(in crate::runtime) fn maybe_emit_revalidate(&mut self, reason: RevalidateReason) {
        let now = self.clock.sample();
        if let Some(last) = self.last_revalidate
            && now.continuous.saturating_sub(last.continuous) < self.policy.revalidate_cooldown
        {
            return;
        }
        self.last_revalidate = Some(now);
        self.model.revalidate_seq = self.model.revalidate_seq.wrapping_add(1);
        self.daemons.schedule_all_registry_refresh_now();
        self.dispatch_worker_event(WorkerEvent::Revalidate { reason });
        self.publish();
    }

    fn allocate_background_generation(&mut self) -> u64 {
        let host_epoch = self.bg_epoch.load(Ordering::Acquire);
        let generation = if host_epoch != 0 {
            host_epoch
        } else {
            self.background_generation = self.background_generation.wrapping_add(1).max(1);
            self.background_generation
        };
        if generation > self.background_generation {
            self.background_generation = generation;
        }
        generation
    }

    fn sync_background_readonly(&mut self) {
        let next = matches!(
            self.background_state,
            crate::runtime::BackgroundLifecycle::Grace { .. }
                | crate::runtime::BackgroundLifecycle::KeepAlive { .. }
        );
        if self.background_readonly != next {
            self.background_readonly = next;
            self.dispatch_worker_event(WorkerEvent::BackgroundReadOnlyChanged(next));
        }
    }

    pub(in crate::runtime) fn current_client_presence(
        &self,
    ) -> ui_core::runtime::activity::ClientPresence {
        let parked = matches!(
            self.background_state,
            crate::runtime::BackgroundLifecycle::Parked
        );
        ui_core::runtime::activity::ClientPresence::from_activity(self.activity, parked)
    }

    pub(in crate::runtime) fn sync_client_presence(&self) {
        self.sync_client_presence_as(self.current_client_presence());
    }

    fn sync_client_presence_as(&self, presence: ui_core::runtime::activity::ClientPresence) {
        if let Ok(control) = self.backend.control() {
            control.client().set_presence(presence);
        }
        if let Some(obs) = &self.observation {
            obs.workspace.client().set_presence(presence);
        }
        self.daemons.set_all_presence(presence);
    }

    fn check_background_grace_expired(
        &mut self,
        sample: ui_core::runtime::clock::ClockSample,
    ) -> bool {
        if let crate::runtime::BackgroundLifecycle::Grace { deadline, .. } = self.background_state
            && deadline.is_expired_at(sample)
        {
            self.enter_graceful_park();
            return true;
        }
        false
    }

    fn handle_power_woke(&mut self, reason: RevalidateReason) {
        let now = self.clock.instant();
        let sample = self.clock.sample();
        if matches!(
            self.background_state,
            crate::runtime::BackgroundLifecycle::Parked
        ) && self.activity.is_background_or_suspended()
        {
            return;
        }
        if matches!(
            self.background_state,
            crate::runtime::BackgroundLifecycle::Grace { .. }
        ) && self.activity.is_background_or_suspended()
        {
            if self.check_background_grace_expired(sample) {
                return;
            }
            // Still inside background grace: probe without cancelling/extending deadline.
            let cancel_stale_dials = matches!(
                reason,
                RevalidateReason::SystemWake { .. } | RevalidateReason::NetworkChanged
            );
            self.daemons
                .on_wake_or_network_change(&self.backend, cancel_stale_dials);
            self.backend.probe_wake_now();
            if let Some(obs) = &self.observation {
                obs.workspace.client().probe_wake_now();
            }
            return;
        }
        let was_parked = matches!(
            self.background_state,
            crate::runtime::BackgroundLifecycle::Parked
        );
        self.background_state = crate::runtime::BackgroundLifecycle::Foreground;
        self.sync_background_readonly();
        self.reconnect.set_suspended(false);
        self.observation_retry.set_suspended(false);
        self.daemons.set_suspended(false);
        if was_parked {
            self.recovery_started = Some((now, "unpark", 1));
            self.daemons.unpark_all_secondary(&self.backend);
            if !self.selected_is_secondary() {
                if !self.model.connected
                    && (self.model.registry_service.is_some()
                        || self.daemons.primary_backend().is_some())
                {
                    self.reconnect.reset_and_retry_now(now);
                    self.model.reconnect = self.reconnect.snapshot();
                } else if self.observation.is_none() && self.model.selected.is_some() {
                    self.observation_retry.reset_and_retry_now(now);
                }
            }
        } else {
            let reason_label = match reason {
                RevalidateReason::SystemWake { .. } => "system_wake",
                RevalidateReason::NetworkChanged => "network_changed",
                RevalidateReason::LongUnfocused { .. } => "long_unfocused",
                RevalidateReason::LinkVerified => "reconnect",
            };
            self.recovery_started = match self.recovery_started {
                Some((started, _, attempts)) => {
                    Some((started, reason_label, attempts.saturating_add(1)))
                }
                None => Some((now, reason_label, 1)),
            };
            let cancel_stale_dials = matches!(
                reason,
                RevalidateReason::SystemWake { .. } | RevalidateReason::NetworkChanged
            );
            self.daemons
                .on_wake_or_network_change(&self.backend, cancel_stale_dials);
            self.backend.probe_wake_now();
            if let Some(obs) = &self.observation {
                obs.workspace.client().probe_wake_now();
            }
            if !self.model.connected
                && (self.reconnect.next_at.is_some() || self.reconnect.exhausted)
            {
                self.reconnect.reset_and_retry_now(now);
                self.model.reconnect = self.reconnect.snapshot();
            }
            if self.observation_retry.next_at.is_some() {
                self.observation_retry.reset_and_retry_now(now);
            }
        }
        self.maybe_emit_revalidate(reason);
        self.sync_client_presence();
    }

    pub(in crate::runtime) fn handle_platform_signal(&mut self, signal: PlatformSignal) {
        let now = self.clock.instant();
        let sample = self.clock.sample();
        match signal {
            PlatformSignal::Activity(mode) => {
                if mode == self.activity
                    && !matches!(
                        self.background_state,
                        crate::runtime::BackgroundLifecycle::Parked
                    )
                {
                    return;
                }
                if mode != ClientActivityMode::SystemSuspended {
                    self.last_ui_activity = mode;
                }
                self.activity = mode;
                self.dispatch_worker_event(WorkerEvent::ActivityChanged(mode));
                match mode {
                    ClientActivityMode::Background => {
                        self.away_since.get_or_insert(sample);
                        if let Some(grace) = self.policy.background_park_grace
                            && matches!(
                                self.background_state,
                                crate::runtime::BackgroundLifecycle::Foreground
                            )
                        {
                            let generation = self.allocate_background_generation();
                            let deadline = ui_core::runtime::clock::ContinuousDeadline::after_from(
                                sample, grace,
                            );
                            self.background_state = crate::runtime::BackgroundLifecycle::Grace {
                                generation,
                                deadline,
                            };
                            self.sync_background_readonly();
                        }
                    }
                    ClientActivityMode::VisibleUnfocused => match self.background_state {
                        crate::runtime::BackgroundLifecycle::Parked => {
                            let away = self
                                .away_since
                                .take()
                                .map(|s| sample.continuous.saturating_sub(s.continuous))
                                .unwrap_or_default();
                            self.handle_power_woke(RevalidateReason::LongUnfocused { away });
                        }
                        crate::runtime::BackgroundLifecycle::Grace { .. }
                        | crate::runtime::BackgroundLifecycle::KeepAlive { .. } => {
                            self.background_state = crate::runtime::BackgroundLifecycle::Foreground;
                            self.sync_background_readonly();
                            self.away_since.get_or_insert(sample);
                        }
                        crate::runtime::BackgroundLifecycle::Foreground => {
                            self.away_since.get_or_insert(sample);
                        }
                    },
                    ClientActivityMode::ForegroundActive => {
                        if matches!(
                            self.background_state,
                            crate::runtime::BackgroundLifecycle::Parked
                        ) {
                            let away = self
                                .away_since
                                .take()
                                .map(|s| sample.continuous.saturating_sub(s.continuous))
                                .unwrap_or_default();
                            self.handle_power_woke(RevalidateReason::LongUnfocused { away });
                        } else {
                            self.background_state = crate::runtime::BackgroundLifecycle::Foreground;
                            self.sync_background_readonly();
                            if let Some(away) = self.away_since.take() {
                                let elapsed = sample.continuous.saturating_sub(away.continuous);
                                if elapsed >= self.policy.long_unfocused_threshold {
                                    self.handle_power_woke(RevalidateReason::LongUnfocused {
                                        away: elapsed,
                                    });
                                } else {
                                    if !self.model.connected
                                        && (self.reconnect.next_at.is_some()
                                            || self.reconnect.exhausted)
                                    {
                                        self.reconnect.retry_now(now);
                                        self.model.reconnect = self.reconnect.snapshot();
                                    }
                                    if self.observation_retry.next_at.is_some() {
                                        self.observation_retry.retry_now(now);
                                    }
                                }
                            }
                        }
                    }
                    ClientActivityMode::SystemSuspended => {
                        self.away_since.get_or_insert(sample);
                        self.reconnect.set_suspended(true);
                        self.observation_retry.set_suspended(true);
                        self.daemons.set_suspended(true);
                    }
                }
            }
            PlatformSignal::PowerSleeping => {
                self.away_since.get_or_insert(sample);
                self.reconnect.set_suspended(true);
                self.observation_retry.set_suspended(true);
                self.daemons.set_suspended(true);
                self.activity = ClientActivityMode::SystemSuspended;
                self.dispatch_worker_event(WorkerEvent::ActivityChanged(
                    ClientActivityMode::SystemSuspended,
                ));
            }
            PlatformSignal::PowerWoke { sleep_duration } => {
                let restored = self.last_ui_activity;
                self.activity = restored;
                self.dispatch_worker_event(WorkerEvent::ActivityChanged(restored));
                if matches!(
                    self.background_state,
                    crate::runtime::BackgroundLifecycle::Parked
                ) {
                    return;
                }
                if restored.is_background_or_suspended()
                    && self.check_background_grace_expired(sample)
                {
                    return;
                }
                let sleep_duration = sleep_duration.unwrap_or_else(|| {
                    self.away_since
                        .take()
                        .map(|s| sample.continuous.saturating_sub(s.continuous))
                        .unwrap_or_default()
                });
                self.handle_power_woke(RevalidateReason::SystemWake { sleep_duration });
            }
            PlatformSignal::Network(change) => {
                // Deduplicate overlapping NSH and native network callbacks for the
                // same kind arriving within 250ms while preserving rapid flips.
                if let Some((prev_kind, prev_at)) = self.last_network
                    && prev_kind == change.kind
                    && now.saturating_duration_since(prev_at) < Duration::from_millis(250)
                {
                    return;
                }
                self.last_network = Some((change.kind, now));
                if change.interface_changed {
                    crate::daemon::dial::notify_network_transition();
                }
                if matches!(change.kind, NetworkKind::Offline) {
                    self.reconnect.set_suspended(true);
                    self.observation_retry.set_suspended(true);
                    self.daemons.set_suspended(true);
                    return;
                }
                if matches!(
                    self.background_state,
                    crate::runtime::BackgroundLifecycle::Parked
                ) {
                    return;
                }
                if self.check_background_grace_expired(sample) {
                    return;
                }
                self.handle_power_woke(RevalidateReason::NetworkChanged);
            }
            PlatformSignal::ProtectedDataAvailable => {
                if matches!(
                    self.background_state,
                    crate::runtime::BackgroundLifecycle::Parked
                ) {
                    return;
                }
                if self.check_background_grace_expired(sample) {
                    return;
                }
                if !cfg!(any(target_os = "ios", target_os = "android")) {
                    self.reconnect.reset_and_retry_now(now);
                }
                self.observation_retry.reset_and_retry_now(now);
                self.daemons.set_suspended(false);
                self.handle_power_woke(RevalidateReason::NetworkChanged);
            }
            PlatformSignal::BackgroundTaskExpiring { generation } => {
                if matches!(
                    self.background_state,
                    crate::runtime::BackgroundLifecycle::Grace {
                        generation: active,
                        ..
                    } if active == generation
                ) {
                    self.enter_graceful_park();
                }
            }
            PlatformSignal::BackgroundKeepAliveChanged {
                active,
                generation,
                timed_out,
            } => {
                if timed_out {
                    if matches!(
                        self.background_state,
                        crate::runtime::BackgroundLifecycle::KeepAlive {
                            generation: current
                        } | crate::runtime::BackgroundLifecycle::Grace {
                            generation: current,
                            ..
                        } if current == generation
                    ) {
                        self.enter_graceful_park();
                    }
                } else if active {
                    if matches!(
                        self.background_state,
                        crate::runtime::BackgroundLifecycle::Grace {
                            generation: current,
                            ..
                        } if current == generation
                    ) {
                        self.background_state =
                            crate::runtime::BackgroundLifecycle::KeepAlive { generation };
                        self.sync_background_readonly();
                    }
                } else if matches!(
                    self.background_state,
                    crate::runtime::BackgroundLifecycle::KeepAlive {
                        generation: current
                    } if current == generation
                ) && self.activity.is_background_or_suspended()
                {
                    self.enter_graceful_park();
                }
            }
            PlatformSignal::MemoryWarning => {
                self.dispatch_worker_event(WorkerEvent::MemoryWarning);
            }
        }
        self.sync_client_presence();
    }

    pub(in crate::runtime) fn enter_graceful_park(&mut self) {
        if matches!(
            self.background_state,
            crate::runtime::BackgroundLifecycle::Parked
        ) {
            return;
        }
        self.sync_client_presence_as(ui_core::runtime::activity::ClientPresence::Parked);
        self.background_state = crate::runtime::BackgroundLifecycle::Parked;
        self.sync_background_readonly();
        self.capture_retained_hints();
        // Withdraw bindings before disconnecting sockets so clean release ACKs succeed.
        let _ = self.withdraw_workspace_bindings(ui_core::runtime::scope::DetachReason::Parked);
        if let Some(mut observation) = self.observation.take() {
            observation.observer.withdraw();
        }
        self.daemons.park_all_secondary();
        self.backend.disconnect();
        self.model.connected = false;
        self.model.service = None;
        self.model.status = Status::ObservationUnavailable;
        self.reconnect.set_suspended(true);
        self.observation_retry.set_suspended(true);
        self.daemons.set_suspended(true);
        self.daemons
            .sync_rows_into(&self.backend, &self.reconnect, &mut self.model);
        self.publish();
    }

    async fn run(mut self) {
        // The startup gate has already published the effective local locale.
        // Apply it before the first connect, projection or queued action.
        self.apply_locale();
        let started = Instant::now();
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if let Err(error) = tokio::task::block_in_place(|| self.connect(1)) {
            self.report_failure("connect", error, started.elapsed());
        }
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            let _ = started;
            self.model.connected = false;
            self.model.error = None;
            self.model.status = Status::NoWorkspaces;
        }
        tokio::task::block_in_place(|| self.daemons.sync_catalog(&self.backend));
        self.publish();
        let mut stopping_at = None;
        let mut shutdown_notified = false;
        loop {
            let wait_interval = tokio::task::block_in_place(|| {
                let stopping = self.stop.load(Ordering::Acquire);
                let mut changed = false;
                if stopping {
                    if !shutdown_notified {
                        shutdown_notified = true;
                        let scope_healthy = self.scope_healthy();
                        self.with_workspace_runtime(|worker, ws| {
                            let mut turn = WorkerTurn {
                                stop: &worker.stop,
                                request: &worker.request,
                                active_request: worker.model.request,
                                scope_healthy,
                                tasks: &mut worker.tasks,
                                ui_wake: &worker.ui_wake,
                            };
                            ws.shutdown(&mut turn);
                        });
                    }
                    self.daemons.cancel_dials();
                    self.refuse_queued_panes();
                    let _ = self.withdraw_workspace_bindings(
                        ui_core::runtime::scope::DetachReason::Shutdown,
                    );
                    if let Some(mut observation) = self.observation.take() {
                        observation.observer.withdraw();
                    }
                } else {
                    if let Some(gap) = self.sleep_detector.poll_sample(
                        self.clock.sample(),
                        Duration::from_secs(2),
                        Duration::from_secs(5),
                    ) {
                        let gap_dur = gap.sleep_duration.max(gap.continuous_elapsed);
                        morino_telemetry::sync::record_stall_detected(
                            morino_telemetry::sync::process_sync_counters(),
                            crate::logging::logger().as_ref(),
                            "sleep_gap",
                            "unverified",
                            0,
                            gap_dur.as_millis() as u64,
                        );
                        self.handle_power_woke(RevalidateReason::SystemWake {
                            sleep_duration: gap_dur,
                        });
                        changed = true;
                    }
                    changed |= self.drain_platform_signals();
                    let action = self.actions.lock_or_recover().take();
                    if let Some(action) = action {
                        let started = Instant::now();
                        let (stage, result) = match action {
                            Action::Connect(request) => {
                                self.reconnect.clear();
                                self.observation_retry.clear();
                                self.model.reconnect = self.reconnect.snapshot();
                                self.daemons
                                    .handle_command(daemons::Command::ProbeOffline, &self.backend);
                                if cfg!(any(target_os = "ios", target_os = "android"))
                                    || (self.selected_is_secondary()
                                        && self.backend.control().is_ok())
                                {
                                    self.model.request = request;
                                    if self.model.registry_request.is_some() {
                                        self.model.registry_request = Some(request);
                                    }
                                    ("connect", Ok(()))
                                } else {
                                    ("connect", self.connect(request))
                                }
                            }
                            Action::Select(request, key, expected, hints) => {
                                self.observation_retry.clear();
                                ("select", self.begin_select(request, key, expected, hints))
                            }
                        };
                        if let Err(error) = result {
                            self.report_failure(stage, error, started.elapsed());
                        }
                        changed = true;
                    } else {
                        let started = Instant::now();
                        match self.events() {
                            Ok(events_changed) => changed |= events_changed,
                            Err(error) => {
                                self.report_failure("events", error, started.elapsed());
                                changed = true;
                            }
                        }
                    }
                    changed |= self.drain_task_outcomes();
                    self.poll_workspace_prewarm();
                    changed |= self.add_projects();
                    changed |= self.drain_platform_signals();
                    changed |= self.pane_commands();
                    changed |= self.with_workspace_runtime(|worker, ws| ws.drain(worker));
                    changed |= self.check_background_grace_expired(self.clock.sample());
                }
                changed |= self.maybe_reconnect();
                changed |= self.maybe_reacquire_observation();
                changed |= self.with_workspace_runtime(|worker, ws| ws.poll_renames(worker));
                self.apply_locale();
                let catalog = (!stopping).then(|| {
                    let backend_requests = self.daemons.connected_requests(&self.backend);
                    let mut seen = HashSet::new();
                    let mut workspaces = Vec::new();
                    if self.model.daemons.is_empty() {
                        for row in &self.model.workspaces {
                            if seen.insert(row.key.clone()) {
                                workspaces.push(WorkspaceLocation {
                                    key: row.key.clone(),
                                    project_id: row.project_id.clone(),
                                    root: row.root().to_path_buf(),
                                    local: self.backend.local_socket().is_some(),
                                });
                            }
                        }
                    } else {
                        for daemon in self.model.daemons.iter().filter(|d| d.connected) {
                            let local = matches!(
                                daemon.endpoint,
                                snapshot::DaemonEndpointSummary::Unix { .. }
                            );
                            for row in &daemon.workspaces {
                                if seen.insert(row.key.clone()) {
                                    workspaces.push(WorkspaceLocation {
                                        key: row.key.clone(),
                                        project_id: row.project_id.clone(),
                                        root: row.root().to_path_buf(),
                                        local,
                                    });
                                }
                            }
                        }
                    }
                    WorkspaceCatalog {
                        connected: self.model.connected || !backend_requests.is_empty(),
                        workspaces,
                        backend_requests,
                    }
                });
                {
                    let scope_healthy = self.scope_healthy();
                    self.with_workspace_runtime(|worker, ws| {
                        let mut turn = WorkerTurn {
                            stop: &worker.stop,
                            request: &worker.request,
                            active_request: worker.model.request,
                            scope_healthy,
                            tasks: &mut worker.tasks,
                            ui_wake: &worker.ui_wake,
                        };
                        let _ = ws.tick_workers(catalog.as_ref(), &mut turn);
                    });
                }
                if stopping {
                    let deadline =
                        *stopping_at.get_or_insert_with(|| Instant::now() + Duration::from_secs(5));
                    if self.workspace_runtime_ref().all_settled() || Instant::now() >= deadline {
                        return None;
                    }
                }
                changed |= self.refresh_server_hostname();
                changed |= self.poll_link_health_and_daemons(self.backend.link_health());
                let healthy_now = if self.model.selected.is_some() {
                    self.scope_healthy()
                } else {
                    self.model.connected
                };
                if healthy_now
                    && let Some((started, reason, attempts)) = self.recovery_started.take()
                {
                    morino_telemetry::sync::record_recovery_completed(
                        morino_telemetry::sync::process_sync_counters(),
                        crate::logging::logger().as_ref(),
                        reason,
                        "recovered",
                        self.clock
                            .instant()
                            .saturating_duration_since(started)
                            .as_millis() as u64,
                        attempts,
                    );
                }
                self.sync_client_presence();
                if changed && !stopping {
                    self.publish();
                }
                let park_wake = match self.background_state {
                    crate::runtime::BackgroundLifecycle::Grace { deadline, .. } => {
                        Some(self.clock.instant() + deadline.remaining_at(self.clock.sample()))
                    }
                    _ => None,
                };
                let next_deadline = [
                    self.reconnect.next_at,
                    self.observation_retry.next_at,
                    park_wake,
                    self.daemons.next_deadline(),
                    self.workspace_runtime_ref().next_deadline(),
                ]
                .into_iter()
                .flatten()
                .min();
                Some(next_deadline.map_or(POLL_INTERVAL, |deadline| {
                    POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now()))
                }))
            });
            let Some(wait_interval) = wait_interval else {
                break;
            };
            self.tasks.wait_tick(wait_interval).await;
        }
        let _ = self.withdraw_workspace_bindings(ui_core::runtime::scope::DetachReason::Shutdown);
        if let Some(mut observation) = self.observation.take() {
            observation.observer.withdraw();
        }
        self.with_workspace_runtime(|_, ws| ws.finish());
        self.daemons.disconnect_all();
        self.backend.disconnect();
    }
}

/// One turn of the runtime thread seen as a [`WorkerHost`].
///
/// The runtime owns the request sequence, the task scope and the UI wake; a
/// worker plugin only sees this narrow view for the duration of one call.
pub(in crate::runtime) struct WorkerTurn<'a> {
    pub stop: &'a AtomicBool,
    pub request: &'a AtomicU64,
    pub active_request: u64,
    pub scope_healthy: bool,
    pub tasks: &'a mut dyn FeatureTasks,
    pub ui_wake: &'a Arc<Notify>,
}

impl WorkerHost for WorkerTurn<'_> {
    fn request(&self) -> u64 {
        self.request.load(Ordering::Acquire)
    }

    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn tasks(&mut self) -> &mut dyn FeatureTasks {
        self.tasks
    }

    fn wake_ui(&self) {
        self.ui_wake.notify_one();
    }

    fn advance(
        &mut self,
        next: u64,
        commit: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<(), String> {
        if self.stopping() {
            return Err("The connection worker has stopped".into());
        }
        commit()?;
        self.request.store(next, Ordering::Release);
        Ok(())
    }

    fn active_request(&self) -> u64 {
        self.active_request
    }

    fn scope_healthy(&self) -> bool {
        self.scope_healthy
    }
}

impl Worker {
    /// The narrow worker host for one turn.
    pub(in crate::runtime) fn worker_turn(&mut self) -> WorkerTurn<'_> {
        let scope_healthy = self.scope_healthy();
        WorkerTurn {
            stop: &self.stop,
            request: &self.request,
            active_request: self.model.request,
            scope_healthy,
            tasks: &mut self.tasks,
            ui_wake: &self.ui_wake,
        }
    }
}
