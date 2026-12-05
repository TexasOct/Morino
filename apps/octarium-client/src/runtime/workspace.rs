//! Control connection, project registration and workspace acquisition.

pub(super) mod backend;
pub(super) mod prewarm;
pub(super) mod registry;
pub(crate) mod worktree;

// Registered foundation; the current product workers are not yet cut over.
#[allow(dead_code)]
pub(crate) mod controller;

#[cfg(test)]
mod tests;

use octarium_domain::workspace::ProjectId;
use octarium_sync::PoisonExt;

use crate::runtime::*;

pub(crate) type ProjectRegistration = Receiver<Result<ProjectId, String>>;

pub(super) struct AddProject {
    root: std::path::PathBuf,
    request: u64,
    service: ServiceId,
    result: SyncSender<Result<ProjectId, String>>,
}

impl Connection {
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

    #[cfg(test)]
    pub(crate) fn select(&self, key: WorkspaceKey) -> Result<u64, String> {
        self.select_with_hints(key, Vec::new())
    }

    pub(crate) fn select_with_hints(
        &self,
        key: WorkspaceKey,
        hints: Vec<SessionKey>,
    ) -> Result<u64, String> {
        self.submit(None, |request| Action::Select(request, key, None, hints))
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
        // Gate registration against the new request before the background worker
        // processes navigation. Lock order is action slot -> admission gate only.
        self.file_creates
            .admissions
            .advance(&self.request, &self.stop, next)?;
        // A single latest-intent slot coalesces rapid selections. Publish the fence
        // under the same lock, so rejection cannot roll back an already seen intent.
        *pending = Some(action(next));
        drop(pending);
        self.wake_worker();
        Ok(next)
    }
}

impl Observation {
    pub(super) fn subscribe(workspace: impl Into<Arc<RemoteWorkspace>>) -> Result<Self, Failure> {
        let workspace = workspace.into();
        let daemon_service = workspace.daemon_service_id()?;
        let backend = workspace.backend();
        let service = backend.identity();
        let sessions =
            SessionController::observe_workspace(backend.clone(), workspace.key().clone(), None)?;
        if let Some(snapshot) = sessions.workspace_observation().snapshot {
            validate_snapshot(snapshot, &service, workspace.key())?;
        }
        Ok(Self {
            backend,
            sessions,
            service,
            daemon_service,
            published_cursor: None,
            details: Default::default(),
            pending_hints: HashSet::new(),
            initial_hints: None,
            git_overview: Default::default(),
            workspace,
        })
    }

    pub(super) fn snapshot(&self) -> Option<&BackendSnapshot> {
        self.sessions.workspace_observation().snapshot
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
            let obs_health = observation.workspace.archive_client().link_health();
            if daemons::is_dead_link(Some(obs_health)) {
                observation
                    .workspace
                    .archive_client()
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
                if let Err(error) = self.begin_select(request, key, None, Vec::new()) {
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
            || !self.snapshots.is_empty();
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
            self.task_outcomes
                .lock_or_recover()
                .retain(|outcome| matches!(outcome, TaskOutcome::WorkspacePrewarmed { .. }));
            self.pending_editor = None;
            self.pending_preferences = None;
            self.warm_readings.clear();
            self.pending_files_changed = false;
            // Reconnection revokes preparation authority, not original request custody.
            self.session_closes.revoke_authorities();
            self.terminals
                .lock()
                .map_err(|_| "Terminal registry unavailable")?
                .clear_current();
            self.withdraw_files();
            self.session.withdraw();
            self.withdraw_sessions();
            if !reconnecting {
                // Acquisition is not proof of native-source replacement. On a
                // reconnect, keep read-only message owners until a validated
                // service/file or membership replaces them.
                self.snapshots.clear();
            }
            self.retire_sessions();
            if self.retired_sessions.len() >= 32 {
                return Err("Original permission observers are retained; reconnect deferred until receipt custody can be transferred.".into());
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
                // Replacing the connection invalidates every retained native tab.
                self.model.sessions_reset = true;
                self.publish();
            }
        }
        let (registry, registry_service) = self.backend.connect()?;
        if previous_backend
            .as_ref()
            .is_some_and(|backend| backend != &registry_service.backend)
        {
            return Err(Failure::new(
                crate::logging::FailureCause::Api(octarium_api::ErrorCode::WrongBackend),
                "The daemon endpoint now belongs to a different backend.",
            ));
        }
        let primary_hostname = self.backend.server_hostname().flatten();
        self.daemons
            .set_primary_connected(registry_service.clone(), &registry, primary_hostname);
        if let Some(local) = self
            .local_preferences
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
        {
            local.retry_open();
        }
        if selected_on_secondary {
            self.reconnect.clear();
            self.model.reconnect = self.reconnect.snapshot();
            return Ok(());
        }
        self.refresh_server_hostname();
        self.model.registry(&registry_service.backend, &registry);
        self.model.registry_service = Some(registry_service);
        self.model.registry_request = Some(request);
        self.model.connected = true;
        self.model.link_health = self.backend.link_health();
        self.model.reconnect = self.reconnect.snapshot();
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
        let retain = self.model.selected.as_ref() == Some(&key)
            && (self.model.service.is_none() || !self.model.connected)
            && !self.snapshots.is_empty();
        if retain && self.retained_service.is_none() {
            self.retained_service = self.model.service.clone();
        }
        let withdrawing = Instant::now();
        self.tasks
            .cancel_where(|group| matches!(group, tasks::TaskGroup::Select(_)));
        self.task_outcomes
            .lock_or_recover()
            .retain(|outcome| matches!(outcome, TaskOutcome::WorkspacePrewarmed { .. }));
        self.pending_editor = None;
        self.pending_preferences = None;
        self.pending_files_changed = false;
        // Replace the request authority, not a healthy leased lane still
        // retained by the editor, terminal or an outstanding receipt.
        self.withdraw_files();
        self.session.withdraw();
        self.withdraw_sessions();
        // Keep source-owned readings while revoking operation authority. Only a
        // validated service/native file or authoritative removal replaces them.
        if !retain {
            self.snapshots.clear();
        }
        self.retire_sessions();
        crate::logging::workspace_selection(
            request,
            "outgoing_observation",
            "ready",
            withdrawing.elapsed(),
        );
        if self.retired_sessions.len() >= 32 {
            return Err(
                "Original permission observers are still pending; workspace replacement deferred."
                    .into(),
            );
        }
        self.model.request = request;
        self.model.registry_request = None;
        // A newly admitted target is not bound to the outgoing observation.
        self.model.service = None;
        self.model.selected = Some(key.clone());
        if !retain {
            self.model.sessions.clear();
            self.model.session_tabs.clear();
        }
        self.model.error = None;
        self.model.status = Status::OpeningWorkspace;
        self.publish();
        let selection = self.workspace_lanes.select(key.clone());
        self.retain_content = retain;
        self.session_closes.revoke_authorities();
        if self.daemons.owns_backend(&key.backend) {
            self.daemons
                .apply_secondary_to_model(&key.backend, &mut self.model);
        } else {
            self.daemons.apply_primary_to_model(&mut self.model);
        }
        let control = self
            .daemons
            .control_for_backend(&self.backend, &key.backend)?
            .clone();
        let expected_daemon = control.daemon_service_id()?;
        if expected
            .as_ref()
            .is_some_and(|expected| expected.daemon != expected_daemon)
        {
            return Err("The original daemon service changed".into());
        }
        let mut hints = ui_hints;
        if let Some(store) = self.presentation.get() {
            // Hidden tabs stay in the saved layout. The dock requests their
            // sessions when selected, so only visible tabs join workspace entry.
            for session_key in
                controller::content::ContentLayout::read(store, &key).selected_sessions()
            {
                if !hints.contains(&session_key) {
                    hints.push(session_key);
                }
            }
        }
        let has_editor = self
            .editors
            .lock()
            .map_err(|_| "Editor registry unavailable")?
            .contains_key(&key);
        if !has_editor {
            let pref_control = control.clone();
            let pref_dir = self.backend.client_directory().to_path_buf();
            let pref_backend = key.backend.clone();
            let pref_key = key.clone();
            let pref_outcomes = self.task_outcomes.clone();
            self.tasks
                .spawn(tasks::TaskGroup::Select(request), async move {
                    let result = crate::preferences::fetch_remote_preference_seed_async(
                        &pref_control,
                        &pref_dir,
                        &pref_backend,
                    )
                    .await;
                    pref_outcomes
                        .lock_or_recover()
                        .push_back(TaskOutcome::PreferencesReady {
                            request,
                            workspace: pref_key,
                            result,
                        });
                });
        }
        let started = Instant::now();
        if expected.is_none() {
            match self
                .prewarm
                .claim(&key, &expected_daemon, request, hints.clone())
            {
                prewarm::Claim::Ready(observation) => {
                    crate::logging::workspace_selection(
                        request,
                        "prewarmed_lane",
                        "ready",
                        started.elapsed(),
                    );
                    return self.finish_workspace_observation(
                        request,
                        key,
                        expected_daemon,
                        hints,
                        *observation,
                    );
                }
                prewarm::Claim::Pending => return Ok(()),
                prewarm::Claim::Miss => {}
            }
        }
        // A provisioned selection must validate its parent against the registry,
        // not against a retained lane’s checkout directory.
        let open = match selection.from_daemon(expected_daemon, expected.is_some())? {
            octarium_client_workspace::Acquisition::Retained(binding) => {
                crate::logging::workspace_selection(
                    request,
                    "retained_lane",
                    "ready",
                    started.elapsed(),
                );
                return self.finish_workspace_acquired(request, key, hints, binding);
            }
            octarium_client_workspace::Acquisition::Fresh(open) => open,
        };

        self.spawn_workspace_acquisition(request, key, open, hints, control, expected);
        Ok(())
    }

    fn spawn_workspace_acquisition(
        &mut self,
        request: u64,
        key: WorkspaceKey,
        open: octarium_client_workspace::WorkspaceOpen,
        hints: Vec<SessionKey>,
        control: ClientControl,
        expected: Option<ProvisionedWorkspace>,
    ) {
        let started = Instant::now();
        let acq_outcomes = self.task_outcomes.clone();
        let acq_key = key.clone();
        self.tasks
            .spawn(tasks::TaskGroup::Select(request), async move {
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
                        request,
                        key: acq_key,
                        hints,
                        started,
                        result,
                    });
            });
    }

    fn retry_workspace_acquisition(
        &mut self,
        request: u64,
        key: WorkspaceKey,
        daemon: ServiceId,
        hints: Vec<SessionKey>,
    ) -> Result<(), Failure> {
        let control = self
            .daemons
            .control_for_backend(&self.backend, &key.backend)?
            .clone();
        let octarium_client_workspace::Acquisition::Fresh(open) = self
            .workspace_lanes
            .select(key.clone())
            .from_daemon(daemon, true)?
        else {
            unreachable!("forced fresh selection never retains a lane");
        };
        self.spawn_workspace_acquisition(request, key, open, hints, control, None);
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
                    request,
                    key,
                    hints,
                    started,
                    result,
                } => {
                    if self.model.request != request
                        || self.request.load(Ordering::Acquire) != request
                    {
                        continue;
                    }
                    if self.model.status != Status::OpeningWorkspace {
                        continue;
                    }
                    match result.and_then(|remote| {
                        self.finish_workspace_acquired(request, key, hints, remote)
                    }) {
                        Ok(()) => changed = true,
                        Err(error) => {
                            self.report_failure("select", error, started.elapsed());
                            changed = true;
                        }
                    }
                }
                TaskOutcome::PreferencesReady {
                    request,
                    workspace,
                    result,
                } => {
                    if self.model.request != request
                        || self.request.load(Ordering::Acquire) != request
                    {
                        continue;
                    }
                    if let Some(pending) = self.pending_editor.take() {
                        if pending.request == request && pending.scope.workspace == workspace {
                            self.attach_editor_with_seed(
                                &pending.control,
                                pending.scope,
                                pending.workspace,
                                result,
                            );
                            changed = true;
                        } else {
                            self.pending_editor = Some(pending);
                        }
                    } else {
                        self.pending_preferences = Some((request, workspace, result));
                    }
                }
                TaskOutcome::WorkspaceGitReady { sweep } => {
                    changed |= self.git_probe.apply(
                        sweep,
                        |key, path| {
                            self.model
                                .workspaces
                                .iter()
                                .any(|row| &row.key == key && row.root() == path)
                        },
                        &mut self.model.workspace_git,
                    );
                }
            }
        }
        changed
    }

    fn attach_editor_with_seed(
        &mut self,
        control: &ClientControl,
        scope: FilesScope,
        editor_workspace: Arc<RemoteWorkspace>,
        seed_result: Result<Option<octarium_store::persistence::ClientStateV4>, String>,
    ) {
        let sessions = editor_workspace.cached_session_keys();
        let layout = self
            .presentation
            .get()
            .map(|store| controller::content::ContentLayout::read(store, editor_workspace.key()));
        let draft_scope = octarium_ui_files::editor::draft_scope::resolve(
            &scope.workspace,
            &sessions,
            layout
                .as_ref()
                .and_then(|layout| layout.first_session_in_empty_dock(sessions.iter())),
            layout
                .as_ref()
                .map(|layout| layout.open_sessions())
                .unwrap_or_default(),
        );
        let editor_result = seed_result.and_then(|seed| {
            let store = crate::preferences::open_remote_preferences_with_seed(
                control,
                self.backend.client_directory(),
                &editor_workspace,
                seed,
            )?;
            let drafts = store.file_drafts(draft_scope);
            let editor = Editor::start(
                scope.clone(),
                editor_workspace,
                Arc::new(drafts),
                self.request.clone(),
            )?;
            self.editors
                .lock()
                .map_err(|_| "Editor registry unavailable".to_owned())?
                .insert(scope.workspace.clone(), editor);
            Ok(())
        });
        if let Err(error) = editor_result {
            self.model.error = Some(format!("Workspace editor unavailable: {error}"));
        }
        self.model.files.scope = Some(scope);
    }

    fn finish_workspace_acquired(
        &mut self,
        request: u64,
        key: WorkspaceKey,
        hints: Vec<SessionKey>,
        binding: Binding<RemoteWorkspace>,
    ) -> Result<(), Failure> {
        let (remote, expected_daemon) = binding.validate().map_err(|error| match error {
            octarium_client_workspace::SourceError::Lease(error) => Failure::from(error),
            octarium_client_workspace::SourceError::Changed => Failure::new(
                crate::logging::FailureCause::Link(
                    crate::InvalidationReason::StaleEpoch,
                    Some(octarium_api::ErrorCode::StaleService),
                ),
                "Daemon service changed. Reconnect explicitly.",
            ),
        })?;
        let observation = Observation::subscribe(remote)?;
        self.finish_workspace_observation(request, key, expected_daemon, hints, observation)
    }

    fn finish_workspace_observation(
        &mut self,
        request: u64,
        key: WorkspaceKey,
        expected_daemon: ServiceId,
        hints: Vec<SessionKey>,
        mut observation: Observation,
    ) -> Result<(), Failure> {
        let workspace_lane_daemon = observation.workspace.daemon_service_id()?;
        if workspace_lane_daemon != expected_daemon || observation.workspace.key() != &key {
            return Err(Failure::new(
                crate::logging::FailureCause::Link(
                    crate::InvalidationReason::StaleEpoch,
                    Some(octarium_api::ErrorCode::StaleService),
                ),
                "Daemon service changed. Reconnect explicitly.",
            ));
        }
        if let Some(snapshot) = observation.snapshot() {
            validate_snapshot(snapshot, &observation.service, &key)?;
        }
        // The acquired workspace owns a distinct service epoch. Its full
        // identity is validated against its own snapshot, not the daemon's
        // control-lane bootstrap identity.
        self.workspace_lanes.remember(&observation.workspace);
        self.session_closes.register(
            request,
            octarium_ui_sessions::controller::closing::CloseAuthority {
                workspace: observation.workspace.key().clone(),
                service: observation.service.clone(),
                backend: observation.workspace.backend(),
                owner: Some(observation.workspace.clone()),
            },
        );
        let retain = std::mem::take(&mut self.retain_content);
        let service_changed = self
            .retained_service
            .as_ref()
            .is_some_and(|previous| previous != &observation.service);
        let snapshot_sessions = observation
            .snapshot()
            .map(|snapshot| snapshot.sessions.clone());
        if retain {
            if let Some(sessions) = snapshot_sessions.as_ref() {
                self.merge_reconnected_sessions(sessions, &observation.service, service_changed);
            }
            // No bootstrap yet: keep the retained readings until events()
            // applies the authoritative snapshot.
        } else {
            self.snapshots = snapshot_sessions
                .as_ref()
                .map(|sessions| {
                    sessions
                        .iter()
                        .map(|snapshot| (snapshot.key.clone(), snapshot.clone()))
                        .collect()
                })
                .unwrap_or_default();
            self.model.sessions = snapshot_sessions
                .as_ref()
                .map(|sessions| {
                    sessions
                        .iter()
                        .map(|session| {
                            // The history owner projects the live snapshot and saved
                            // prefix after the baseline rows are published.
                            SessionRow::from_snapshot(session, Arc::default(), 0)
                        })
                        .collect()
                })
                .unwrap_or_default();
            self.model.session_tabs = self
                .snapshots
                .values()
                .map(|session| (session.key.clone(), NativeTab::from_snapshot(session)))
                .collect();
        }
        self.model.service = Some(observation.service.clone());
        self.retained_service = None;
        if retain {
            self.model.sessions_reset = service_changed;
        } else {
            // A new workspace observation is a full native-scope replacement: the
            // app must observe every retained row and tab even at equal revisions.
            self.model.sessions_reset = true;
        }
        self.model
            .sessions_dirty
            .extend(self.model.sessions.iter().map(|row| row.key.clone()));
        self.files_incarnation = self
            .files_incarnation
            .checked_add(1)
            .ok_or("Files observation sequence exhausted")?;
        let scope = FilesScope {
            workspace: observation.workspace.key().clone(),
            request,
            incarnation: self.files_incarnation,
        };
        let files = observation.workspace.files();
        if files.workspace() != &scope.workspace {
            return Err("Files handle belongs to another workspace".into());
        }
        // The tree starts after the existing preference writer hydrates. Never
        // publish a default ordering over a still-unavailable saved choice.
        self.files = None;
        let existing_editor = self
            .editors
            .lock()
            .map_err(|_| "Editor registry unavailable")?
            .get(&scope.workspace)
            .cloned();
        if let Some(editor) = existing_editor {
            if let Err(error) = editor.attach(scope.clone(), observation.workspace.clone()) {
                self.model.error = Some(format!("Workspace editor unavailable: {error}"));
            }
            self.model.files.scope = Some(scope.clone());
        } else if let Some((pref_request, pref_workspace, seed_result)) =
            self.pending_preferences.take()
            && pref_request == request
            && pref_workspace == key
        {
            if let Ok(control) = self
                .daemons
                .control_for_backend(&self.backend, &key.backend)
                .cloned()
            {
                self.attach_editor_with_seed(
                    &control,
                    scope.clone(),
                    observation.workspace.clone(),
                    seed_result,
                );
            }
        } else if let Ok(control) = self
            .daemons
            .control_for_backend(&self.backend, &key.backend)
            .cloned()
        {
            self.pending_editor = Some(PendingEditorAttachment {
                request,
                control,
                scope: scope.clone(),
                workspace: observation.workspace.clone(),
            });
        }
        // Re-admit navigation only after acquisition validated this control
        // bootstrap against the workspace transport, never its observation epoch.
        self.daemons
            .project_registry_for(&expected_daemon, &mut self.model);
        self.model.registry_service = Some(expected_daemon.clone());
        self.model.registry_request = Some(request);
        self.model.connected = true;
        self.git.attach(
            GitScope {
                workspace: observation.workspace.key().clone(),
                request,
                incarnation: self.files_incarnation,
            },
            observation.workspace.git().service(),
            observation.workspace.workspace_root().to_path_buf(),
        );
        self.model.git = self.git.view.clone();
        // Preparing an observation never starts a process. Finish this fallible
        // acquisition before transferring any session custody.
        let mut registry = self
            .terminals
            .lock()
            .map_err(|_| "Terminal registry unavailable")?;
        let reusable = registry.adopt(
            request,
            observation.workspace.key(),
            observation.workspace.workspace_root(),
            &expected_daemon,
            |owner| owner.invalidation().is_none(),
        );
        let terminal = if let Some(binding) = reusable {
            binding
        } else {
            TerminalBinding {
                request,
                authority_request: request,
                retired: Arc::new(AtomicBool::new(false)),
                controller: octarium_ui_terminal::controller::TerminalController::start()
                    .map_err(|error| error.to_string())?,
                scope: octarium_ui_terminal::controller::TerminalScope::new(
                    observation.workspace.key().clone(),
                    observation.workspace.workspace_root().to_path_buf(),
                    registry
                        .take_restore_identity(observation.workspace.key())
                        .unwrap_or_default(),
                ),
                opener: Arc::new(observation.workspace.pty_opener()),
                agent_intent: None,
                owner: observation.workspace.clone(),
                control_service: expected_daemon,
            }
        };
        // No view is necessarily mounted yet. Parking must gate the controller
        // itself, not depend on a native view eventually running its cleanup.
        terminal.controller.set_display_active(false);
        registry.publish(terminal.clone());
        drop(registry);
        *self
            .terminal
            .lock()
            .map_err(|_| "Terminal registry unavailable")? = Some(terminal);
        // Only transfer originals after fallible actor acquisition has finished.
        // A failed selection must leave their exact previous owner retained.
        self.session = observation
            .sessions
            .inherit_custody(&mut self.retired_sessions, &mut self.draft_factory)?;
        // Attach only after every fallible acquisition and the atomic custody
        // move. Refusal remains queue feedback, not a failed ownership transfer.
        self.session
            .attach_recovery(&observation.backend, observation.workspace.key());
        if let Some(snapshot) = observation.snapshot() {
            self.session.discover_recoveries(&snapshot.queue_recoveries);
        }
        self.retired_sessions
            .retain(|owner| owner.has_permission_receipts() || owner.has_custody());
        if snapshot_sessions.is_some() {
            self.reveal_workspace(&mut observation, hints);
        } else {
            observation.initial_hints = Some(hints);
        }
        self.observation = Some(observation);
        // A validated workspace observation is the recovery success boundary;
        // a control-only reconnect must not reset the retry budget.
        self.reconnect.clear();
        self.model.reconnect = self.reconnect.snapshot();
        Ok(())
    }

    pub(super) fn reveal_workspace(
        &mut self,
        observation: &mut Observation,
        mut hints: Vec<SessionKey>,
    ) {
        if hints.is_empty()
            && let Some(store) = self.presentation.get()
            && let Some(key) =
                controller::content::ContentLayout::read(store, observation.workspace.key())
                    .first_session_in_empty_dock(self.model.sessions.iter().map(|row| &row.key))
        {
            hints.push(key.clone());
        }
        observation.admit_prewarmed_details(&hints, &mut self.inbox, &mut self.warm_readings);
        self.prepare_workspace_details(observation, self.model.request, hints);
        self.git_status_cache.reveal(
            &crate::runtime::git::overview_key(observation),
            &mut self.git,
        );
        self.model.files.cached_tree = self
            .files_tree_cache
            .restore(&files::ReadKey::from_observation(observation));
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
            .add_project(&root, &service)
            .map_err(|error| format!("Could not add {}: {error}", root.display()));
        let changed = added.is_ok();
        let _ = result.try_send(added);
        changed
    }

    /// Validate and register the project without provisioning a workspace.
    fn add_project(
        &mut self,
        root: &std::path::Path,
        service: &ServiceId,
    ) -> Result<ProjectId, String> {
        let control = self.daemons.control_for_service(&self.backend, service)?;
        let validated = control
            .validate_project(root)
            .map_err(|error| error.to_string())?;
        let project = control
            .register_project_metadata(
                root,
                validated.display_name.clone(),
                validated.description.clone(),
            )
            .map_err(|error| error.to_string())?;
        let registry = control
            .registry_snapshot_at(service)
            .map_err(|error| error.to_string())?;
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

fn validate_snapshot(
    snapshot: &BackendSnapshot,
    service: &ServiceId,
    key: &WorkspaceKey,
) -> Result<(), String> {
    if &snapshot.cursor.service != service
        || service.epoch == 0
        || service.backend != key.backend
        || snapshot
            .sessions
            .iter()
            .any(|session| session.key.workspace != *key)
    {
        return Err("Daemon returned a foreign service or workspace snapshot".into());
    }
    Ok(())
}
