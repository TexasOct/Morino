//! Workspace hosts retained by the application, independently of feature views.

use std::{
    collections::HashMap,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use octarium_api::{BackendError, BackendHandle, BackendId, ErrorCode, WorkspaceKey};

use super::{AdoptedSplit, HostBinding, HostError, LocalBackendHost, RuntimeDependencies};
use crate::persistence::SplitStorePaths;
use crate::workspaces::WorkspaceRegistryAdapter;

mod provisioning;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceAcquireToken {
    owner: u64,
    sequence: u64,
    workspace: WorkspaceKey,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerAdmissionToken {
    owner: u64,
    sequence: u64,
}

struct AdmissionHold {
    token: OwnerAdmissionToken,
    deadline: Instant,
}

impl WorkspaceAcquireToken {
    pub fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }
}

pub enum WorkspaceAcquirePoll {
    Pending,
    Ready {
        binding: HostBinding,
        handle: BackendHandle,
    },
    Failed(BackendError),
}

pub enum OwnerShutdownPoll {
    Pending,
    Complete,
    Failed(BackendError),
}

struct UnavailableReservationPreflight;
impl octarium_api::workspace::provisioning::WorkspaceReservationPreflight
    for UnavailableReservationPreflight
{
    fn validate_session(
        &self,
        _agent: &str,
        _settings: &octarium_api::workspace::drafts::WorkspaceDraftSettings,
        _payload: &octarium_api::workspace::drafts::WorkspaceDraftPayload,
    ) -> Result<(), BackendError> {
        Err(BackendError::new(
            ErrorCode::Unsupported,
            "Agent directory is unavailable for cached reservation preflight",
        ))
    }
}

enum SlotState {
    Composing(JoinHandle<Result<LocalBackendHost, HostError>>),
    Ready(Box<LocalBackendHost>),
    Failed(BackendError),
    Retired,
}

struct Slot {
    token: WorkspaceAcquireToken,
    state: SlotState,
    retirement: Option<Shutdown>,
}

struct Shutdown {
    deadline: Instant,
    error: Option<BackendError>,
}

/// Construct and admit workspaces on a background startup/navigation caller.
/// Activation and registry admission can perform or wait for filesystem work.
/// Polling only joins completed composition and backend workers.
pub struct LocalBackendOwner {
    owner: u64,
    sequence: u64,
    paths: SplitStorePaths,
    adopted: AdoptedSplit,
    registry: WorkspaceRegistryAdapter,
    reservations: super::execution::ExecutionReservations,
    session_root_override: Option<PathBuf>,
    runtime_dependencies: RuntimeDependencies,
    capacity: NonZeroUsize,
    slots: HashMap<WorkspaceKey, Slot>,
    shutdown: Option<Shutdown>,
    admission_hold: Option<AdmissionHold>,
}

impl LocalBackendOwner {
    pub fn open(
        paths: &SplitStorePaths,
        session_root_override: Option<PathBuf>,
        runtime_dependencies: RuntimeDependencies,
        capacity: NonZeroUsize,
    ) -> Result<Self, HostError> {
        let adopted = super::activate_with_logger(paths, runtime_dependencies.logger())?;
        let registry = WorkspaceRegistryAdapter::open_published(
            paths.clone(),
            adopted.generation.clone(),
            adopted.backend_id.clone(),
        )
        .map_err(|error| HostError::Backend(error.to_string()))?;
        Ok(Self {
            owner: super::binding::allocate_owner()?,
            sequence: 0,
            paths: paths.clone(),
            adopted,
            registry,
            reservations: super::execution::ExecutionReservations::with_catalog(
                runtime_dependencies.catalog(),
            ),
            session_root_override,
            runtime_dependencies,
            capacity,
            slots: HashMap::new(),
            shutdown: None,
            admission_hold: None,
        })
    }

    /// Captures the configured session-free reader, restricted to registered
    /// project roots. Invoke off the foreground thread; no workspace slot,
    /// runtime, session or persistent registration is created by this read.
    pub fn project_settings_reader(&self) -> octarium_agent_protocol::ModelCatalogReader {
        let registry = self.registry.clone();
        let reader = self.runtime_dependencies.offline_reader();
        let directory = self.runtime_dependencies.agent_directory();
        std::sync::Arc::new(move |root| {
            if !registry
                .snapshot()
                .projects
                .iter()
                .any(|project| project.id.as_path() == root)
            {
                return Err("Project is no longer registered".into());
            }
            if let Some(directory) = &directory {
                let project = octarium_domain::workspace::ProjectId::from_persisted_path(root)
                    .map_err(|error| error.to_string())?;
                directory.project_catalog(&registry, &project)
            } else {
                reader(root)
            }
        })
    }

    /// Explicit project preference mutation, independent of catalog reads.
    /// Invoke off the foreground thread; admitted writes are not cancelled by
    /// dropping an observer or navigating away.
    pub fn project_agent_selection(
        &self,
    ) -> std::sync::Arc<
        dyn Fn(octarium_domain::workspace::ProjectId, String) -> Result<(), String> + Send + Sync,
    > {
        let registry = self.registry.clone();
        let directory = self.runtime_dependencies.agent_directory();
        std::sync::Arc::new(move |project, agent| {
            directory
                .as_ref()
                .ok_or("Agent directory is unavailable")?
                .choose_project(&registry, &project, &agent)
                .map_err(|error| error.to_string())
        })
    }

    /// Side-effect-free agent/model access before a workspace exists.
    pub fn project_agent_settings_reader(
        &self,
    ) -> std::sync::Arc<
        dyn Fn(
                octarium_domain::workspace::ProjectId,
                Option<String>,
            ) -> Result<octarium_api::snapshots::ProjectAgentSettings, String>
            + Send
            + Sync,
    > {
        let registry = self.registry.clone();
        let directory = self.runtime_dependencies.agent_directory();
        let reader = self.project_settings_reader();
        let profile = self.runtime_dependencies.profile();
        std::sync::Arc::new(move |project, agent| {
            if let Some(directory) = &directory {
                directory.project_settings(&registry, &project, agent.as_deref())
            } else {
                let identity = profile.as_ref().map(|profile| profile.identity());
                let selected = identity
                    .as_ref()
                    .map(|identity| identity.key.as_str().to_owned())
                    .unwrap_or_else(|| "default".into());
                if agent.as_ref().is_some_and(|agent| agent != &selected) {
                    return Err("Agent is not registered".into());
                }
                Ok(octarium_api::snapshots::ProjectAgentSettings::new(
                    identity
                        .map(|identity| {
                            vec![octarium_api::snapshots::AgentOption::new(
                                selected.clone(),
                                identity.display_name,
                                true,
                                None,
                            )]
                        })
                        .unwrap_or_default(),
                    selected,
                    crate::agents::settings_snapshot(&reader(project.as_path())?),
                ))
            }
        })
    }

    /// Cached first-Send reservation preflight. Capturing and invoking this port
    /// performs no catalog read, process launch, workspace acquisition or Send.
    /// An explicit successful project settings read must have populated evidence.
    pub fn workspace_reservation_preflight(
        &self,
        project: &octarium_domain::workspace::ProjectId,
    ) -> std::sync::Arc<
        dyn octarium_api::workspace::provisioning::WorkspaceReservationPreflight + Send + Sync,
    > {
        match self.runtime_dependencies.agent_directory() {
            Some(directory) => directory.workspace_reservation_preflight(project),
            None => std::sync::Arc::new(UnavailableReservationPreflight),
        }
    }

    /// Captured adapter storage policy, including the configured override.
    pub fn session_storage_root(
        &self,
        workspace: &Path,
    ) -> Result<PathBuf, octarium_agent_protocol::AgentCatalogError> {
        self.session_root_override
            .clone()
            .map(Ok)
            .unwrap_or_else(|| self.runtime_dependencies.storage_root(workspace))
    }

    /// Cached dependency knowledge for the selected project's default agent.
    /// This never resolves executables or reads storage on the foreground path.
    pub fn dependency_resolution_known(&self, workspace: Option<&WorkspaceKey>) -> bool {
        if let Some(directory) = self.runtime_dependencies.agent_directory() {
            let key = workspace
                .and_then(|workspace| self.registry.registered(&workspace.workspace))
                .and_then(|(_, project)| {
                    self.registry
                        .project_agent(&project.id, directory.default_key().as_str())
                        .ok()
                })
                .unwrap_or_else(|| directory.default_key().as_str().to_owned());
            directory.resolution_known(&key)
        } else {
            self.runtime_dependencies.profile().is_some_and(|profile| {
                !matches!(
                    profile.availability(),
                    octarium_agent_protocol::AgentAvailability::Unknown
                )
            })
        }
    }

    pub fn backend_id(&self) -> &BackendId {
        &self.adopted.backend_id
    }

    /// Freeze acquisition at native commitment without stopping undecided scopes.
    pub fn hold_shutdown_admission(
        &mut self,
        deadline: Instant,
    ) -> Result<OwnerAdmissionToken, BackendError> {
        if self.shutdown.is_some() {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "owner is shutting down",
            ));
        }
        if let Some(hold) = &self.admission_hold {
            if hold.deadline != deadline {
                return Err(BackendError::new(
                    ErrorCode::Closed,
                    "shutdown deadline changed",
                ));
            }
            return Ok(hold.token.clone());
        }
        let sequence = self.sequence.checked_add(1).ok_or_else(|| {
            BackendError::new(ErrorCode::Closed, "owner admission identity exhausted")
        })?;
        self.sequence = sequence;
        let token = OwnerAdmissionToken {
            owner: self.owner,
            sequence,
        };
        self.admission_hold = Some(AdmissionHold {
            token: token.clone(),
            deadline,
        });
        Ok(token)
    }

    /// Withdraw only the original admission hold, before physical shutdown.
    pub fn cancel_shutdown_admission(&mut self, token: &OwnerAdmissionToken) -> bool {
        if self.shutdown.is_some()
            || self
                .admission_hold
                .as_ref()
                .is_none_or(|hold| &hold.token != token)
        {
            return false;
        }
        self.admission_hold = None;
        true
    }
    pub fn generation(&self) -> &str {
        &self.adopted.generation
    }
    pub fn paths(&self) -> &SplitStorePaths {
        &self.paths
    }

    /// The same serialized registry authority used by every scoped worker.
    pub fn registry(&self) -> WorkspaceRegistryAdapter {
        self.registry.clone()
    }

    pub fn workspace_tokens(&self) -> Vec<WorkspaceAcquireToken> {
        self.slots.values().map(|slot| slot.token.clone()).collect()
    }

    /// Explicit teardown only. The caller first obtains exact session release
    /// evidence; this boundary fences the scope and owns physical worker join.
    pub fn begin_workspace_retirement(
        &mut self,
        token: &WorkspaceAcquireToken,
        deadline: Instant,
    ) -> Result<(), BackendError> {
        self.admit(&token.workspace)?;
        let slot = self.slot_mut(token)?;
        if slot.retirement.is_none() {
            slot.retirement = Some(Shutdown {
                deadline,
                error: None,
            });
        }
        drive_slot_retirement(slot);
        Ok(())
    }

    pub fn poll_workspace_retirement(
        &mut self,
        token: &WorkspaceAcquireToken,
    ) -> Result<OwnerShutdownPoll, BackendError> {
        let slot = self.slot_mut(token)?;
        if slot.retirement.is_none() {
            return Err(BackendError::new(
                ErrorCode::NotFound,
                "scope retirement has not begun",
            ));
        }
        drive_slot_retirement(slot);
        let retirement = slot.retirement.as_ref().expect("retained retirement");
        Ok(match &retirement.error {
            Some(error) => OwnerShutdownPoll::Failed(error.clone()),
            None if matches!(slot.state, SlotState::Retired) => OwnerShutdownPoll::Complete,
            None => OwnerShutdownPoll::Pending,
        })
    }

    /// Forget a fully joined host so archived workspaces no longer use slot capacity.
    pub fn forget_retired_workspace(
        &mut self,
        token: &WorkspaceAcquireToken,
    ) -> Result<(), BackendError> {
        let slot = self.slot_mut(token)?;
        if !matches!(slot.state, SlotState::Retired)
            || slot
                .retirement
                .as_ref()
                .is_none_or(|retirement| retirement.error.is_some())
        {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "workspace retirement has not completed",
            ));
        }
        self.slots.remove(&token.workspace);
        Ok(())
    }

    pub fn acquire_workspace(
        &mut self,
        workspace: WorkspaceKey,
    ) -> Result<WorkspaceAcquireToken, BackendError> {
        self.try_acquire_workspace(workspace)?
            .ok_or_else(|| BackendError::new(ErrorCode::Busy, "registry ownership is contended"))
    }

    /// Only actual registry mutex contention leaves this original operation
    /// unstarted. Capacity, poison, stale identity and closure remain errors.
    pub fn try_acquire_workspace(
        &mut self,
        workspace: WorkspaceKey,
    ) -> Result<Option<WorkspaceAcquireToken>, BackendError> {
        self.admit(&workspace)?;
        if let Some(slot) = self.slots.get(&workspace)
            && (!matches!(slot.state, SlotState::Retired)
                || slot
                    .retirement
                    .as_ref()
                    .is_none_or(|retirement| retirement.error.is_some()))
        {
            if slot.retirement.is_some() {
                return Err(BackendError::new(
                    ErrorCode::Closed,
                    "workspace retirement is retained",
                ));
            }
            return Ok(Some(slot.token.clone()));
        }
        if !self.slots.contains_key(&workspace) && self.slots.len() >= self.capacity.get() {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "workspace slot capacity reached",
            ));
        }
        let registered = match self.registry.try_registered_access(&workspace.workspace)? {
            crate::workspaces::RegistryAccess::WouldBlock => return Ok(None),
            crate::workspaces::RegistryAccess::Ready(registered) => registered,
        };
        if registered.is_none() {
            return Err(BackendError::new(
                ErrorCode::NotFound,
                "workspace is not registered",
            ));
        }
        let sequence = self.sequence.checked_add(1).ok_or_else(|| {
            BackendError::new(
                ErrorCode::Closed,
                "workspace acquisition identity exhausted",
            )
        })?;
        self.sequence = sequence;
        let token = WorkspaceAcquireToken {
            owner: self.owner,
            sequence,
            workspace: workspace.clone(),
        };
        let paths = self.paths.clone();
        let mut adopted = self.adopted.clone();
        let registry = self.registry.clone();
        let root = self.session_root_override.clone();
        let dependencies = self
            .runtime_dependencies
            .clone()
            .with_reservations(self.reservations.clone());
        let target = workspace.clone();
        let job = thread::Builder::new()
            .name("octarium-workspace-acquire".into())
            .spawn(move || {
                let snapshot = registry.snapshot();
                if let Some(version) = snapshot.version {
                    adopted.published.backend_state.revision = adopted
                        .published
                        .backend_state
                        .revision
                        .max(version.revision);
                }
                adopted.published.backend_state.projects = snapshot
                    .projects
                    .into_iter()
                    .map(|project| (project.id.clone(), project))
                    .collect();
                adopted.published.backend_state.workspaces = snapshot
                    .workspaces
                    .into_iter()
                    .map(|workspace| (workspace.id.clone(), workspace))
                    .collect();
                adopted.published.backend_state.workspace_naming = snapshot.workspace_naming;
                LocalBackendHost::compose_configured_shared(
                    paths,
                    adopted,
                    Some(target),
                    root,
                    dependencies,
                    Some(registry),
                )
            })
            .map_err(|error| BackendError::new(ErrorCode::WorkerFailed, error.to_string()))?;
        self.slots.insert(
            workspace,
            Slot {
                token: token.clone(),
                state: SlotState::Composing(job),
                retirement: None,
            },
        );
        Ok(Some(token))
    }

    pub fn poll_workspace(
        &mut self,
        token: &WorkspaceAcquireToken,
    ) -> Result<WorkspaceAcquirePoll, BackendError> {
        self.admit(&token.workspace)?;
        let slot = self.slot_mut(token)?;
        if slot.retirement.is_some() {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "workspace is retiring",
            ));
        }
        settle_composition(slot);
        Ok(match &slot.state {
            SlotState::Composing(_) => WorkspaceAcquirePoll::Pending,
            SlotState::Ready(host) => match host.handle() {
                Some(handle) => WorkspaceAcquirePoll::Ready {
                    binding: host.binding(),
                    handle,
                },
                None => WorkspaceAcquirePoll::Failed(BackendError::new(
                    ErrorCode::Closed,
                    "workspace host retired",
                )),
            },
            SlotState::Failed(error) => WorkspaceAcquirePoll::Failed(error.clone()),
            SlotState::Retired => WorkspaceAcquirePoll::Failed(BackendError::new(
                ErrorCode::Closed,
                "workspace host retired",
            )),
        })
    }

    pub fn workspace_handle(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<BackendHandle, BackendError> {
        self.admit(workspace)?;
        if self
            .slots
            .get(workspace)
            .is_some_and(|slot| slot.retirement.is_some())
        {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "workspace is retiring",
            ));
        }
        match self.slots.get(workspace).map(|slot| &slot.state) {
            Some(SlotState::Ready(host)) => host
                .handle()
                .ok_or_else(|| BackendError::new(ErrorCode::Closed, "workspace host retired")),
            Some(SlotState::Composing(_)) => Err(BackendError::new(
                ErrorCode::Busy,
                "workspace composition is pending",
            )),
            Some(SlotState::Failed(error)) => Err(error.clone()),
            Some(SlotState::Retired) => Err(BackendError::new(
                ErrorCode::Closed,
                "workspace host retired",
            )),
            None => Err(BackendError::new(
                ErrorCode::NotFound,
                "workspace has not been acquired",
            )),
        }
    }

    pub fn terminal_agent_admission(
        &self,
        token: &WorkspaceAcquireToken,
    ) -> Result<crate::backend::TerminalAgentAdmission, BackendError> {
        self.admit(&token.workspace)?;
        let slot = self.slots.get(&token.workspace).ok_or_else(|| {
            BackendError::new(ErrorCode::NotFound, "workspace acquisition is not retained")
        })?;
        if slot.token != *token || token.owner != self.owner {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "workspace acquisition is no longer current",
            ));
        }
        if slot.retirement.is_some() {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "workspace is retiring",
            ));
        }
        match &slot.state {
            SlotState::Ready(host) => host
                .terminal_agent_admission()
                .ok_or_else(|| BackendError::new(ErrorCode::Closed, "workspace host retired")),
            SlotState::Failed(error) => Err(error.clone()),
            _ => Err(BackendError::new(ErrorCode::Busy, "workspace is not ready")),
        }
    }

    fn admit(&self, workspace: &WorkspaceKey) -> Result<(), BackendError> {
        if workspace.backend != self.adopted.backend_id {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "foreign workspace",
            ));
        }
        if self.shutdown.is_some() || self.admission_hold.is_some() {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "owner admission is closed",
            ));
        }
        Ok(())
    }

    fn slot_mut(&mut self, token: &WorkspaceAcquireToken) -> Result<&mut Slot, BackendError> {
        if token.owner != self.owner {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "foreign acquisition owner",
            ));
        }
        let slot = self.slots.get_mut(&token.workspace).ok_or_else(|| {
            BackendError::new(ErrorCode::NotFound, "workspace acquisition is not retained")
        })?;
        if slot.token != *token {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "stale acquisition token",
            ));
        }
        Ok(slot)
    }

    /// After the application exit decision, close admission and start every
    /// ready scope's retirement before polling any one scope for completion.
    /// Composition that finishes later inherits this same absolute deadline.
    pub fn begin_shutdown(&mut self, timeout: Duration) -> Result<(), BackendError> {
        if self.shutdown.is_some() {
            return Ok(());
        }
        let deadline = Instant::now().checked_add(timeout).ok_or_else(|| {
            BackendError::new(ErrorCode::InvalidInput, "shutdown deadline overflow")
        })?;
        self.begin_shutdown_until(deadline)
    }

    pub fn begin_shutdown_until(&mut self, deadline: Instant) -> Result<(), BackendError> {
        if self.shutdown.is_some() {
            return Ok(());
        }
        let deadline = self
            .admission_hold
            .as_ref()
            .map_or(deadline, |hold| deadline.min(hold.deadline));
        self.shutdown = Some(Shutdown {
            deadline,
            error: None,
        });
        self.drive_shutdown();
        Ok(())
    }

    pub fn poll_shutdown(&mut self) -> Result<OwnerShutdownPoll, BackendError> {
        if self.shutdown.is_none() {
            return Err(BackendError::new(
                ErrorCode::NotFound,
                "shutdown has not begun",
            ));
        }
        self.drive_shutdown();
        let shutdown = self.shutdown.as_mut().expect("captured shutdown");
        if self
            .slots
            .values()
            .any(|slot| matches!(slot.state, SlotState::Composing(_) | SlotState::Ready(_)))
        {
            if Instant::now() >= shutdown.deadline {
                shutdown.error.get_or_insert_with(|| {
                    BackendError::new(
                        ErrorCode::DeadlineExceeded,
                        "owner cleanup deadline exceeded",
                    )
                });
            }
            return Ok(match &shutdown.error {
                Some(error) => OwnerShutdownPoll::Failed(error.clone()),
                None => OwnerShutdownPoll::Pending,
            });
        }
        Ok(match &shutdown.error {
            Some(error) => OwnerShutdownPoll::Failed(error.clone()),
            None => OwnerShutdownPoll::Complete,
        })
    }

    /// A failure does not surrender unfinished composition or physical workers.
    /// Continue polling with the original deadline until these owners settle.
    pub fn shutdown_workers_pending(&self) -> bool {
        self.shutdown.is_some()
            && self
                .slots
                .values()
                .any(|slot| matches!(slot.state, SlotState::Composing(_) | SlotState::Ready(_)))
    }

    fn drive_shutdown(&mut self) {
        let Some(shutdown) = self.shutdown.as_mut() else {
            return;
        };
        for slot in self.slots.values_mut() {
            settle_composition(slot);
            if let SlotState::Ready(host) = &mut slot.state {
                if !host.closed {
                    host.closed = true;
                    if let Some(revision) = host.revision.checked_add(1) {
                        host.revision = revision;
                    }
                }
                if let Err(error) = host.start_retirement(shutdown.deadline) {
                    shutdown.error.get_or_insert_with(|| {
                        BackendError::new(ErrorCode::WorkerFailed, error.to_string())
                    });
                }
            }
        }
        for slot in self.slots.values_mut() {
            if let SlotState::Ready(host) = &mut slot.state {
                if let Err(error) = host.poll_retirement() {
                    shutdown.error.get_or_insert_with(|| {
                        BackendError::new(ErrorCode::PartialTeardown, error.to_string())
                    });
                }
                if host.worker.is_none() {
                    slot.state = SlotState::Retired;
                }
            }
        }
    }
}

fn drive_slot_retirement(slot: &mut Slot) {
    settle_composition(slot);
    let retirement = slot.retirement.as_mut().expect("retirement owner");
    if let SlotState::Ready(host) = &mut slot.state {
        host.closed = true;
        if let Err(error) = host.start_retirement(retirement.deadline) {
            retirement.error.get_or_insert_with(|| {
                BackendError::new(ErrorCode::WorkerFailed, error.to_string())
            });
        }
        if let Err(error) = host.poll_retirement() {
            retirement.error.get_or_insert_with(|| {
                BackendError::new(ErrorCode::PartialTeardown, error.to_string())
            });
        }
        if host.worker.is_none() {
            slot.state = SlotState::Retired;
        }
    }
    if let SlotState::Failed(error) = &slot.state {
        retirement.error.get_or_insert_with(|| error.clone());
    }
    if !matches!(slot.state, SlotState::Retired) && Instant::now() >= retirement.deadline {
        retirement.error.get_or_insert_with(|| {
            BackendError::new(
                ErrorCode::DeadlineExceeded,
                "workspace cleanup deadline exceeded",
            )
        });
    }
}

fn settle_composition(slot: &mut Slot) {
    if !matches!(&slot.state, SlotState::Composing(job) if job.is_finished()) {
        return;
    }
    let SlotState::Composing(job) = std::mem::replace(
        &mut slot.state,
        SlotState::Failed(BackendError::new(
            ErrorCode::WorkerFailed,
            "workspace composition panicked",
        )),
    ) else {
        unreachable!();
    };
    slot.state = match job.join() {
        Ok(Ok(host)) => SlotState::Ready(Box::new(host)),
        Ok(Err(error)) => {
            SlotState::Failed(BackendError::new(ErrorCode::ReadFailed, error.to_string()))
        }
        Err(_) => SlotState::Failed(BackendError::new(
            ErrorCode::WorkerFailed,
            "workspace composition panicked",
        )),
    };
}

#[cfg(test)]
mod tests;
