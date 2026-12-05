//! Worker startup, mailbox composition, polling and bounded shutdown.

use octarium_sync::PoisonExt;

use crate::runtime::*;

impl Connection {
    pub(crate) fn start(
        profile: crate::management::LocalProfile,
        startup_profile: Option<crate::daemon::ProfileId>,
        local_ready: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        Self::start_with_profile(
            profile,
            crate::preferences::client_directory(),
            startup_profile,
            local_ready,
        )
    }

    #[cfg(test)]
    pub(super) fn start_in(
        profile: crate::management::LocalProfile,
        client_directory: std::path::PathBuf,
        local_ready: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        Self::start_with_profile(profile, client_directory, None, local_ready)
    }

    pub(super) fn start_with_profile(
        profile: crate::management::LocalProfile,
        client_directory: std::path::PathBuf,
        startup_profile: Option<crate::daemon::ProfileId>,
        local_ready: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        let backend = BackendOwner::new(profile, client_directory.clone());
        Self::start_worker(backend, client_directory, startup_profile, local_ready)
    }

    #[cfg(test)]
    pub(crate) fn start_with_connector(
        connector: Arc<dyn crate::ipc::BusinessConnector>,
        client_directory: std::path::PathBuf,
    ) -> std::io::Result<Self> {
        let backend = BackendOwner::new_with_connector(connector, client_directory.clone());
        Self::start_worker(
            backend,
            client_directory,
            None,
            Arc::new(AtomicBool::new(true)),
        )
    }

    fn start_worker(
        backend: BackendOwner,
        client_directory: std::path::PathBuf,
        startup_profile: Option<crate::daemon::ProfileId>,
        local_ready: Arc<AtomicBool>,
    ) -> std::io::Result<Self> {
        let file_creates = files::create::Owner::default();
        let worker_file_creates = file_creates.clone();
        let local_preferences = Arc::new(Mutex::new(None));
        let worker_preferences = local_preferences.clone();
        let presentation = Arc::new(std::sync::OnceLock::new());
        let worker_presentation = presentation.clone();
        let prewarm_window_ready = Arc::new(AtomicBool::new(false));
        let worker_prewarm_window_ready = prewarm_window_ready.clone();
        let terminal = Arc::new(Mutex::new(None));
        let worker_terminal = terminal.clone();
        let terminals = Arc::new(Mutex::new(TerminalRegistry::default()));
        let worker_terminals = terminals.clone();
        let actions = Arc::new(Mutex::new(None));
        let pending = actions.clone();
        let latest = Arc::new(Mutex::new(Latest::default()));
        let request = Arc::new(AtomicU64::new(1));
        let stop = Arc::new(AtomicBool::new(false));
        let mailbox = latest.clone();
        let current = request.clone();
        let stopping = stop.clone();
        let (sessions, inbox) = mailbox::channel_init();
        let inbox = match crate::logging::logger() {
            Some(logger) => inbox.with_logger(logger),
            None => inbox,
        };
        let locale = Arc::new(Mutex::new(SupportedLocale::default()));
        let worker_locale = locale.clone();
        let editors = Arc::new(Mutex::new(HashMap::new()));
        let worker_editors = editors.clone();
        let workspace_lanes = Arc::new(WorkspaceOwner::default());
        let worker_workspace_lanes = workspace_lanes.clone();
        let (panes, pane_intents) = mpsc::sync_channel(16);
        let reading_demand = session::details::DemandSlot::default();
        let worker_reading_demand = reading_demand.clone();
        let git_demand = OverviewDemand::default();
        let worker_git_demand = git_demand.clone();
        let (projects, project_roots) = mpsc::sync_channel(2);
        let (creations, creation_intents) = mpsc::sync_channel(1);
        let git = {
            let _guard = crate::async_runtime::runtime().enter();
            GitReader::start()?
        };
        // Capture storage policy once; reconnecting never recaptures it. The
        // injected factory opens each scoped store lazily on the worker.
        let draft_root = client_directory.join("session-drafts-v1");
        let draft_runtime = crate::async_runtime::runtime().clone();
        let draft_factory = DraftFactory::new(move |key| {
            octarium_ui_sessions::controller::SessionDraftStore::new(
                draft_root.clone(),
                octarium_store::persistence::DraftScope::new(
                    key.workspace.backend.clone(),
                    key.workspace.workspace.clone(),
                ),
            )
            .start_on(&draft_runtime)
        });
        let worker_notify = Arc::new(tokio::sync::Notify::new());
        let worker_task_notify = worker_notify.clone();
        let history_wake_notify = worker_notify.clone();
        let inbox = inbox.with_wake(Arc::new(move || history_wake_notify.notify_one()));
        crate::async_runtime::spawn(async move {
            let inbox = inbox.into_inbox();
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
                terminal: worker_terminal,
                terminals: worker_terminals,
                editors: worker_editors,
                viewport_cache: {
                    viewport_cache::remove_legacy_excerpt_cache(&client_directory);
                    viewport_cache::Cache::memory()
                },
                bookmarks: viewport_cache::Cache::open_bookmarks(client_directory.clone()),
                viewport_handoffs: Default::default(),
                backend,
                daemons: daemons::DaemonPool::with_startup_profile(startup_profile),
                actions: pending,
                latest: mailbox,
                request: current,
                stop: stopping,
                observation: None,
                model: Snapshot::connecting(1),
                reconnect: ReconnectState::default(),
                retained_service: None,
                retain_content: false,
                inbox,
                warm_readings: Default::default(),
                pending_files_changed: false,
                pane_intents,
                reading_demand: worker_reading_demand,
                git_demand: worker_git_demand,
                file_creates: worker_file_creates,
                project_roots,
                creation_intents,
                creations: Default::default(),
                renames: Default::default(),
                session_renames: Default::default(),
                session_closes: Default::default(),
                workspace_lanes: worker_workspace_lanes,
                session: SessionHandle::default(),
                draft_factory: Some(draft_factory),
                snapshots: HashMap::new(),
                retired_sessions: Vec::new(),
                locale: worker_locale,
                locale_applied: SupportedLocale::default(),
                local_preferences: worker_preferences,
                presentation: worker_presentation,
                files: None,
                files_registration: octarium_ui_files::browser::workspace::register(),
                git,
                git_status_cache: Default::default(),
                files_tree_cache: Default::default(),
                files_incarnation: 0,
                files_admission_error: None,
                projected_rows: 0,
                tasks: tasks::TaskRunner::new(worker_task_notify),
                task_outcomes: Arc::default(),
                prewarm: Default::default(),
                prewarm_window_ready: worker_prewarm_window_ready,
                pending_editor: None,
                pending_preferences: None,
                git_probe: Default::default(),
            }
            .run()
            .await;
        });
        let git_submit = octarium_ui_git::runtime::register_intents(
            {
                let stop = stop.clone();
                let request = request.clone();
                move || (!stop.load(Ordering::Acquire)).then(|| request.load(Ordering::Acquire))
            },
            {
                let panes = panes.clone();
                move |intent| panes.try_send(PaneIntent::Git(Box::new(intent))).is_ok()
            },
        );
        Ok(Self {
            prewarm_window_ready,
            worker_notify,
            local_preferences,
            presentation,
            terminal,
            terminals,
            editors,
            workspace_lanes,
            actions,
            latest,
            request,
            stop,
            sessions: Rc::new(sessions),
            locale,
            panes,
            reading_demand,
            git_demand,
            git_submit,
            #[cfg(test)]
            registry_refreshes: Default::default(),
            file_creates,
            projects,
            creations,
        })
    }

    #[cfg(test)]
    pub(crate) fn start_isolated(
        socket: std::path::PathBuf,
        client_directory: std::path::PathBuf,
    ) -> std::io::Result<Self> {
        Self::start_in(
            crate::management::LocalProfile::attach(socket),
            client_directory,
            Arc::new(AtomicBool::new(true)),
        )
    }

    pub(crate) fn take(&self) -> Option<Snapshot> {
        self.latest.try_lock().ok()?.take()
    }

    pub(crate) fn files_wake(&self) -> Arc<super::files::wake::FilesWake> {
        self.latest.lock_or_recover().files_wake.clone()
    }

    pub(crate) fn model_wake(&self) -> Arc<super::files::wake::FilesWake> {
        self.latest.lock_or_recover().model_wake.clone()
    }

    pub(crate) fn stop(&self) {
        self.file_creates.admissions.stop(&self.stop);
        self.sessions.close();
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Worker {
    pub(super) fn publish(&mut self) {
        self.publish_with_files_hint(false);
    }

    pub(super) fn publish_with_files_hint(&mut self, files_changed: bool) {
        if !self.stop.load(Ordering::Acquire)
            && self.request.load(Ordering::Acquire) == self.model.request
        {
            let dirty = std::mem::take(&mut self.model.sessions_dirty);
            let reset = std::mem::take(&mut self.model.sessions_reset);
            let model = self.model.clone();
            let (files_wake, model_wake) = {
                let mut latest = self.latest.lock_or_recover();
                latest.publish(model, dirty, reset);
                latest.files_pending |= files_changed;
                (
                    latest.files_pending.then(|| latest.files_wake.clone()),
                    latest.model_wake.clone(),
                )
            };
            if let Some(wake) = files_wake {
                wake.notify();
            }
            model_wake.notify();
        }
    }

    /// Revoke authority that belonged to the failed physical link while
    /// retaining the last authoritative readings. Content is removed only by
    /// [`Self::release`] (an explicit release) or an authoritative snapshot.
    fn withdraw_link_authority(&mut self) {
        if let Ok(mut registry) = self.terminals.lock() {
            registry.clear_current();
        }
        self.warm_readings.clear();
        self.pending_files_changed = false;
        self.retain_content = false;
        self.withdraw_files();
        self.workspace_lanes.prune();
        self.session.withdraw();
        self.withdraw_sessions();
    }

    fn fail(&mut self, error: String) {
        self.withdraw_link_authority();
        self.model.error = Some(error);
        self.model.service = None;
        self.model.registry_service = None;
        self.model.registry_request = None;
        // A connection or observation failure is not an authoritative removal.
        // Keep the retained rows, transcripts and saved history readable.
        self.model.status = Status::ObservationUnavailable;
        self.publish();
        self.retire_sessions();
    }

    fn release(&mut self, error: String) {
        self.withdraw_link_authority();
        self.retained_service = None;
        self.reconnect.clear();
        self.model.reconnect = self.reconnect.snapshot();
        self.daemons.clear_primary_authority();
        self.daemons.set_primary_error(Some(error.clone()));
        self.model.error = Some(error);
        self.model.service = None;
        self.model.registry_service = None;
        self.model.registry_request = None;
        self.model.history.clear();
        for row in &mut self.model.sessions {
            row.withdraw();
            row.transcript = Default::default();
            row.reading_namespace = 0;
        }
        self.model.sessions_reset = true;
        self.model.status = Status::ObservationUnavailable;
        self.publish();
        self.retire_sessions();
    }

    /// The physical link is gone. Keep the selected workspace, registry,
    /// service identity and all retained readings so the UI can render a stale
    /// but complete view while recovery runs.
    pub(super) fn link_lost(&mut self, error: String) {
        if self.retained_service.is_none() {
            self.retained_service = self.model.service.clone();
        }
        self.withdraw_link_authority();
        if self.selected_is_secondary() {
            if let Some(key) = &self.model.selected {
                self.daemons
                    .mark_secondary_link_lost(&key.backend, error.clone());
            }
        } else {
            self.daemons.clear_primary_authority();
            self.daemons.set_primary_error(Some(error.clone()));
        }
        self.model.error = Some(error);
        self.model.connected = false;
        self.model.status = Status::ObservationUnavailable;
        self.publish();
        self.retire_sessions();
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
            .cancel_where(|group| matches!(group, tasks::TaskGroup::Select(_)));
        self.task_outcomes
            .lock_or_recover()
            .retain(|outcome| matches!(outcome, TaskOutcome::WorkspaceGitReady { .. }));
        self.pending_editor = None;
        self.pending_preferences = None;
        self.model.connected = false;
        self.model.registry_request = None;
        self.model.registry_service = None;
        self.observation_lost(DAEMON_DISCONNECTED.into());
    }

    /// The control link may still be alive; only this workspace observation is
    /// unavailable. Navigation and retained readings stay visible.
    fn observation_lost(&mut self, error: String) {
        if self.retained_service.is_none() {
            self.retained_service = self.model.service.clone();
        }
        self.withdraw_link_authority();
        self.model.error = Some(error);
        self.model.service = None;
        self.model.status = Status::ObservationUnavailable;
        self.publish();
        self.retire_sessions();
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
        if !self.reconnect.take_due(Instant::now()) {
            return false;
        }
        self.model.reconnect = self.reconnect.snapshot();
        let started = Instant::now();
        let request = self.model.request;
        match self.connect(request) {
            Ok(()) => {
                // The budget resets only after the workspace observation is
                // reacquired; a control-only success can still be followed by
                // a failed observation.
            }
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
                    // Configuration, identity and custody refusals must not
                    // destroy retained readings; stop the automatic budget.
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

    async fn run(mut self) {
        // The startup gate has already published the effective local locale.
        // Apply it before the first connect, projection or queued action.
        self.apply_locale();
        let started = Instant::now();
        if let Err(error) = tokio::task::block_in_place(|| self.connect(1)) {
            self.report_failure("connect", error, started.elapsed());
        }
        tokio::task::block_in_place(|| self.daemons.sync_catalog(&self.backend));
        self.publish();
        let mut stopping_at = None;
        loop {
            // The retained business adapters still have synchronous calls. Scope
            // their work to one turn; the worker itself never parks a thread.
            let wait_interval = tokio::task::block_in_place(|| {
                let stopping = self.stop.load(Ordering::Acquire);
                let files_error = self.model.files.error.clone();
                let mut changed = self.apply_edits();
                changed |= self.poll_retired_sessions();
                if stopping {
                    self.daemons.cancel_dials();
                    self.refuse_queued_panes();
                    self.withdraw_files();
                    self.session.withdraw();
                    self.withdraw_sessions();
                    if let Some(observation) = &mut self.observation {
                        changed |= observation.sessions.poll().needs_frame;
                    }
                    let deadline =
                        *stopping_at.get_or_insert_with(|| Instant::now() + Duration::from_secs(5));
                    if (self.inbox.settled()
                        && self.session_closes.is_empty()
                        && self.session.is_settled()
                        && self
                            .retired_sessions
                            .iter()
                            .all(|owner| owner.permission_receipts_settled())
                        && self.observation.as_ref().is_none_or(|observation| {
                            observation.sessions.permission_receipts_settled()
                        }))
                        || Instant::now() >= deadline
                    {
                        return None;
                    }
                } else {
                    let action = self.actions.lock_or_recover().take();
                    if let Some(action) = action {
                        // Draft owners and original observers outlive connection
                        // replacement. A disk error must not prevent reconnecting.
                        let started = Instant::now();
                        let (stage, result) = match action {
                            Action::Connect(request) => {
                                // An explicit reconnect cancels the pending
                                // automatic budget and starts a fresh one only
                                // if this attempt fails.
                                self.reconnect.clear();
                                self.model.reconnect = self.reconnect.snapshot();
                                ("connect", self.connect(request))
                            }
                            Action::Select(request, key, expected, hints) => {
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
                    for snapshot in self.snapshots.values() {
                        if self
                            .session
                            .fence_context(snapshot, self.model.service.as_ref())
                        {
                            changed = true;
                            self.inbox.mark_dirty(snapshot.key.clone());
                        }
                    }
                    changed |= self.inbox.reconcile_command_discovery(
                        &mut self.session,
                        self.model.request,
                        self.model.service.as_ref(),
                        &self.snapshots,
                    );
                    changed |= self.poll_details();
                    self.poll_workspace_prewarm();
                    self.poll_git_overview();
                    self.maybe_probe_workspace_git();
                    changed |= self.add_projects();
                    changed |= self.create_sessions();
                    changed |= self.commands();
                }
                changed |= self.maybe_reconnect();
                changed |= self.poll_creation();
                changed |= self.poll_first_prompts();
                self.poll_closes();
                changed |= self.poll_workspace_rename();
                let files_changed = self.project_files() || self.model.files.error != files_error;
                changed |= files_changed;
                changed |= self.tick_git();
                if self.model.git != self.git.view {
                    self.model.git = self.git.view.clone();
                    changed = true;
                }
                changed |= self.apply_edits();
                for snapshot in self.snapshots.values() {
                    if self.session.reconcile(
                        snapshot,
                        self.model.service.as_ref(),
                        self.inbox.pinned(&snapshot.key),
                    ) {
                        changed = true;
                        self.inbox.mark_dirty(snapshot.key.clone());
                    }
                }
                if self.inbox.poll_inspections(
                    &mut self.session,
                    self.model.request,
                    self.model.service.as_ref(),
                    &self.snapshots,
                ) {
                    changed = true;
                    self.inbox.mark_all_dirty();
                }
                changed |= self.inbox.poll_command_discovery(&mut self.session);
                changed |= self.inbox.deliver_created(&mut self.session);
                if self
                    .session
                    .poll_queue(&self.snapshots, &|key| self.inbox.pinned(key), stopping)
                {
                    changed = true;
                    self.inbox.mark_all_dirty();
                }
                changed |= self.apply_locale();
                changed |= self
                    .inbox
                    .poll_history(self.request.load(Ordering::Acquire));
                changed |= self.refresh_server_hostname();
                changed |= self.poll_link_health_and_daemons(self.backend.link_health());
                if changed {
                    self.project_sessions();
                }
                // Publish paging availability from the same snapshot as the reading.
                changed |= self.project_history();
                self.pending_files_changed |= files_changed;
                if changed {
                    let files_changed = std::mem::take(&mut self.pending_files_changed);
                    self.publish_with_files_hint(files_changed);
                }
                let executor = crate::async_runtime::runtime();
                self.viewport_cache.flush(executor, Instant::now());
                self.bookmarks.flush(executor, Instant::now());
                let next_deadline = self
                    .observation
                    .as_ref()
                    .and_then(|observation| observation.details.next_deadline());
                let next_deadline = match (next_deadline, self.reconnect.next_at) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                let next_deadline = match (next_deadline, self.daemons.next_deadline()) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
                Some(next_deadline.map_or(POLL_INTERVAL, |deadline| {
                    POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now()))
                }))
            });
            let Some(wait_interval) = wait_interval else {
                break;
            };
            self.tasks.wait_tick(wait_interval).await;
        }
        // Accepted draft writes outlive their observers. Cleanup never joins on the UI.
        // Process termination is not a flush barrier; an unsaved notice is not durability.
        self.session.withdraw();
        self.withdraw_sessions();
        self.retire_sessions();
        self.daemons.disconnect_all();
        self.backend.disconnect();
        let executor = crate::async_runtime::runtime();
        self.viewport_cache.finish(executor);
        self.bookmarks.finish(executor);
    }
}
