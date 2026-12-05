use super::super::*;
use super::controller::content::ContentLayout;
use octarium_sync::PoisonExt;

const CONCURRENT: usize = 2;
const RETAINED: usize = 4;

#[derive(Default)]
pub(in crate::runtime) struct Prewarm {
    next: u64,
    attempted: HashMap<WorkspaceKey, ServiceId>,
    acquiring: HashMap<WorkspaceKey, Acquire>,
    ready: VecDeque<Ready>,
}

struct Ready {
    key: WorkspaceKey,
    observation: Box<Observation>,
    hints: Vec<SessionKey>,
    empty_layout: Option<ContentLayout>,
    detail_deadline: Instant,
    resources: Option<Resources>,
}

struct Resources {
    files: Option<FileBrowser>,
    git: Option<crate::ipc::remote::git_overview::Overview>,
    deadline: Instant,
}

impl Ready {
    fn settled(&self) -> bool {
        self.resources
            .as_ref()
            .is_some_and(|resources| resources.files.is_none() && resources.git.is_none())
    }
}

impl Resources {
    fn start(
        observation: &Observation,
        preferences: Option<octarium_domain::settings::file_tree::FileTreePreferences>,
        waker: &std::task::Waker,
    ) -> Self {
        let root = observation.workspace.workspace_root();
        let wake = waker.clone();
        let files = preferences.and_then(|preferences| {
            let directory_lane = observation.workspace.files().directory_lane();
            FileBrowser::subscribe(
                FilesScope {
                    workspace: observation.workspace.key().clone(),
                    request: 0,
                    incarnation: 0,
                },
                root.display().to_string(),
                move || directory_lane.replica(),
                Arc::new(AtomicU64::new(0)),
                preferences,
                octarium_ui_files::browser::Disclosure {
                    expanded: Default::default(),
                    save: Box::new(|_, _| Ok(())),
                },
                move || wake.wake_by_ref(),
            )
            .ok()
        });
        Self {
            files,
            git: observation.workspace.observe_git_overview().ok(),
            deadline: Instant::now() + Duration::from_secs(2),
        }
    }
}

pub(super) struct Selection {
    pub(super) request: u64,
    pub(super) hints: Vec<SessionKey>,
}

struct Acquire {
    ticket: u64,
    selection: Option<Selection>,
}

pub(super) enum Claim {
    Miss,
    Pending,
    Ready(Box<Observation>),
}

impl Prewarm {
    fn start(&mut self, key: WorkspaceKey, daemon: ServiceId) -> u64 {
        self.next += 1;
        self.attempted.insert(key.clone(), daemon);
        self.acquiring.insert(
            key,
            Acquire {
                ticket: self.next,
                selection: None,
            },
        );
        self.next
    }

    fn finish(&mut self, key: &WorkspaceKey, ticket: u64) -> Option<Acquire> {
        if self.acquiring.get(key)?.ticket != ticket {
            return None;
        }
        self.acquiring.remove(key)
    }

    fn in_flight(&self) -> usize {
        self.acquiring.len() + self.ready.iter().filter(|ready| !ready.settled()).count()
    }

    pub(super) fn claim(
        &mut self,
        key: &WorkspaceKey,
        daemon: &ServiceId,
        request: u64,
        hints: Vec<SessionKey>,
    ) -> Claim {
        if self.attempted.get(key) != Some(daemon) {
            return Claim::Miss;
        }
        if let Some(acquire) = self.acquiring.get_mut(key) {
            acquire.selection = Some(Selection { request, hints });
            return Claim::Pending;
        }
        if let Some(index) = self
            .ready
            .iter()
            .position(|candidate| &candidate.key == key)
            && let Some(ready) = self.ready.remove(index)
            && ready.observation.workspace.invalidation().is_none()
        {
            return Claim::Ready(ready.observation);
        }
        Claim::Miss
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
        let mut seen = HashSet::new();
        let mut candidates: Vec<_> = workspace_rows(&self.model)
            .filter_map(|row| {
                if !seen.insert(&row.key) {
                    return None;
                }
                if self
                    .model
                    .projects_for_backend(&row.key.backend)
                    .iter()
                    .any(|project| project.id == row.project_id && project.archived)
                {
                    return None;
                }
                let control = self
                    .daemons
                    .control_for_backend(&self.backend, &row.key.backend)
                    .ok()?
                    .clone();
                let daemon = control.daemon_service_id().ok()?;
                (daemon.backend == row.key.backend).then_some((row, control, daemon))
            })
            .collect();
        self.prewarm.ready.retain_mut(|ready| {
            if ready.observation.workspace.invalidation().is_some() {
                return false;
            }
            ready.observation.sessions.poll();
            let state = ready.observation.sessions.workspace_observation();
            !state.closed
                && !state.released
                && candidates.iter().any(|(row, _, daemon)| {
                    row.key == ready.key && *daemon == ready.observation.daemon_service
                })
        });
        self.prewarm.attempted.retain(|key, daemon| {
            self.prewarm.acquiring.contains_key(key)
                || candidates
                    .iter()
                    .any(|(row, _, current)| row.key == *key && current == daemon)
        });
        for ready in &mut self.prewarm.ready {
            if let Some(snapshot) = ready.observation.snapshot()
                && let Some(layout) = ready.empty_layout.take()
                && let Some(key) = layout.first_session_in_empty_dock(
                    snapshot.sessions.iter().map(|session| &session.key),
                )
            {
                ready.hints.push(key.clone());
            }
            ready
                .observation
                .poll_prewarm_details(&ready.hints, self.tasks.waker());
            if ready.resources.is_none()
                && (ready.observation.prewarm_details_ready(&ready.hints)
                    || Instant::now() >= ready.detail_deadline)
            {
                let preferences = self
                    .local_preferences
                    .lock_or_recover()
                    .as_ref()
                    .and_then(|local| local.file_tree());
                ready.resources = Some(Resources::start(
                    &ready.observation,
                    preferences,
                    self.tasks.waker(),
                ));
            }
            let Some(resources) = ready.resources.as_mut() else {
                continue;
            };
            if Instant::now() >= resources.deadline {
                resources.files = None;
                resources.git = None;
                continue;
            }
            if let Some(view) = resources.files.as_ref().and_then(FileBrowser::take) {
                if let Some(tree) = view
                    .tree
                    .filter(|_| view.error.is_none() && view.loading.is_none())
                {
                    self.files_tree_cache.replace(
                        files::ReadKey::from_observation(&ready.observation),
                        Some(Arc::new(tree)),
                    );
                    resources.files = None;
                } else if view.error.is_some() {
                    resources.files = None;
                }
            }
            if let Some(stream) = &mut resources.git {
                match stream.poll_woken(self.tasks.waker()) {
                    Ok(Some(overview)) => {
                        if matches!(overview, octarium_api::observe::resources::GitOverview::Repository { repository, .. } if repository.workspace_root == ready.observation.workspace.workspace_root())
                        {
                            self.git_status_cache.replace(
                                files::ReadKey::from_observation(&ready.observation),
                                Some(Arc::new(overview.clone())),
                            );
                        }
                        resources.git = None;
                    }
                    Err(_) => resources.git = None,
                    Ok(None) => {}
                }
            }
        }
        while self
            .prewarm
            .ready
            .iter()
            .filter(|ready| ready.settled())
            .count()
            > RETAINED
        {
            let Some((index, _)) = self
                .prewarm
                .ready
                .iter()
                .enumerate()
                .filter(|(_, ready)| ready.settled())
                .min_by_key(|(_, ready)| {
                    self.model
                        .member_activity
                        .get(&ready.key)
                        .is_some_and(|activity| activity.running > 0)
                })
            else {
                break;
            };
            if let Some(ready) = self.prewarm.ready.remove(index) {
                ready
                    .observation
                    .cache_prewarmed_details(&mut self.warm_readings);
            }
        }
        candidates.sort_by_key(|(row, _, _)| {
            std::cmp::Reverse(
                self.model
                    .member_activity
                    .get(&row.key)
                    .map_or(0, |activity| activity.running),
            )
        });
        for (row, control, daemon) in candidates {
            if self.prewarm.in_flight() >= CONCURRENT {
                break;
            }
            if self.model.selected.as_ref() == Some(&row.key)
                || self.prewarm.attempted.contains_key(&row.key)
            {
                continue;
            }
            let key = row.key.clone();
            let project = row.project_id.clone();
            let ticket = self.prewarm.start(key.clone(), daemon.clone());
            let outcomes = self.task_outcomes.clone();
            self.tasks.spawn(tasks::TaskGroup::Prewarm, async move {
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
        let Some(acquire) = self.prewarm.finish(&key, ticket) else {
            return false;
        };
        let selected = acquire
            .selection
            .filter(|selection| selection.request == self.request.load(Ordering::Acquire));
        let result = result.and_then(Observation::subscribe);
        if let Some(selection) = selected {
            let result = match result {
                Ok(observation) => self.finish_workspace_observation(
                    selection.request,
                    key,
                    daemon,
                    selection.hints,
                    observation,
                ),
                Err(_) => self.retry_workspace_acquisition(
                    selection.request,
                    key,
                    daemon,
                    selection.hints,
                ),
            };
            if let Err(error) = result {
                self.report_failure("select", error, Duration::ZERO);
            }
            return true;
        }
        if let Ok(mut observation) = result
            && observation.daemon_service == daemon
            && workspace_rows(&self.model).any(|row| row.key == key)
            && self
                .daemons
                .control_for_backend(&self.backend, &key.backend)
                .ok()
                .and_then(|control| control.daemon_service_id().ok())
                .as_ref()
                == Some(&daemon)
            && let Some(store) = self.presentation.get()
        {
            let layout = ContentLayout::read(store, &key);
            let hints = layout.selected_sessions();
            observation.poll_prewarm_details(&hints, self.tasks.waker());
            self.prewarm.ready.push_back(Ready {
                key,
                observation: Box::new(observation),
                empty_layout: hints.is_empty().then_some(layout),
                hints,
                detail_deadline: Instant::now() + Duration::from_secs(2),
                resources: None,
            });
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

#[cfg(test)]
mod tests;
