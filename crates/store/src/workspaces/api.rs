//! API-conformant adapter over the durable backend registry.
//!
//! The adapter owns the versioned `BackendState` document and persists each
//! registry mutation before it reports success. Client ordering/preferences may
//! then reference the returned identities without racing an unflushed registry
//! change.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, TryLockError},
    time::Instant,
};

use arc_swap::ArcSwapOption;
use morino_api::{
    BackendId,
    commands::CapturedRegistryAuthority,
    error::{BackendError, ErrorCode},
    identity::ResourceKey,
    snapshots::{RegistrySnapshot, RegistryVersion},
};
use morino_client_store::coordinator::WriteFence;
use morino_domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId};
use morino_sync::PoisonExt;

use crate::persistence::{
    BackendState, BackendStateError, DurableHistoryStore, MigrationError, SPLIT_STORE_WRITE_LOCK,
    SplitStorePaths, initialize_generation,
};

mod provisioning;
pub use provisioning::{
    WorkspaceDispatchAdmission, WorkspaceDispatchWinner, WorkspaceNativeAckRecorder,
};
mod registry;
mod removal;
mod sessions;

pub use sessions::{SessionReadRegistry, SessionReadSource};

#[cfg(test)]
mod tests;

/// Durable registry mutations. Each call validates and persists the candidate
/// document before returning, so a reported identity is already durable.
/// Clones serialize mutations through the same registry state.
#[derive(Clone)]
pub struct WorkspaceRegistryAdapter {
    paths: SplitStorePaths,
    backend_key: WorkspaceRegistryKey,
    state: Arc<Mutex<AdapterState>>,
    committed: Arc<ArcSwapOption<BackendState>>,
}

struct AdapterState {
    generation: String,
    state: Arc<BackendState>,
}

enum RegistryMutation<T> {
    Written(T),
    Unchanged(T),
}

/// Contention is an unstarted read, distinct from a missing registry target.
pub enum RegistryAccess<T> {
    Ready(T),
    WouldBlock,
}

/// The final, original-intent deletion. Client references must already have
/// been retired; this call never rebases authority or expands project members.
#[derive(Clone, Debug)]
pub struct CapturedRegistryRemoval {
    pub authority: CapturedRegistryAuthority,
    pub workspaces: Vec<WorkspaceId>,
    pub project: Option<ProjectId>,
    pub deadline: Instant,
}

#[derive(Clone, Debug)]
pub struct RegistryRemovalReceipt {
    pub backend_id: BackendId,
    pub generation: String,
    pub original_revision: u64,
    pub revision: u64,
    pub removed: Vec<WorkspaceDefinition>,
    pub project: Option<ProjectMetadata>,
}

#[derive(Clone, Debug)]
pub struct RegistryRemovalFailure {
    pub error: BackendError,
    /// A write was attempted; failed acknowledgment does not prove no effect.
    pub effect_uncertain: bool,
}

/// The local backend identity plus its active generation directory.
#[derive(Clone, Debug)]
pub struct WorkspaceRegistryKey {
    pub generation: String,
    pub backend_id: BackendId,
}

impl WorkspaceRegistryAdapter {
    /// Open an existing generation or initialize an empty one at `paths`.
    pub fn open_or_init(
        paths: SplitStorePaths,
        generation: impl Into<String>,
        backend_id: BackendId,
    ) -> Result<Self, BackendError> {
        let published =
            initialize_generation(&paths, generation, backend_id).map_err(migration_error)?;
        Ok(Self::from_committed(paths, published.backend_state))
    }

    /// Adopt an already-published generation validated at the given paths.
    pub fn open_published(
        paths: SplitStorePaths,
        generation: impl Into<String>,
        backend_id: BackendId,
    ) -> Result<Self, BackendError> {
        let generation = generation.into();
        let activation = crate::persistence::load_activation(&paths)
            .map_err(migration_error)?
            .ok_or_else(|| BackendError::new(ErrorCode::NotFound, "no activation manifest"))?;
        if activation.generation != generation || activation.backend_id != backend_id {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "activation manifest does not match the requested generation",
            ));
        }
        let published =
            crate::persistence::read_generation(&paths, &activation).map_err(migration_error)?;
        Ok(Self::from_committed(paths, published.backend_state))
    }

    pub fn durable_history(&self) -> DurableHistoryStore {
        DurableHistoryStore::for_split_store(&self.paths)
    }

    fn from_committed(paths: SplitStorePaths, state: BackendState) -> Self {
        let generation = state.generation.clone();
        let backend_id = state.backend_id.clone();
        let state = Arc::new(state);
        Self {
            paths,
            backend_key: WorkspaceRegistryKey {
                generation: generation.clone(),
                backend_id,
            },
            committed: Arc::new(ArcSwapOption::from(Some(Arc::clone(&state)))),
            state: Arc::new(Mutex::new(AdapterState { generation, state })),
        }
    }

    /// Publish in the same order as the serialized adapter writes. Readers
    /// see a whole committed revision; a writer doing I/O does not gate them.
    fn adopt_committed(&self, resident: &mut Arc<BackendState>, next: BackendState) {
        if **resident != next {
            *resident = Arc::new(next);
        }
        if self
            .committed
            .load()
            .as_ref()
            .is_none_or(|current| !Arc::ptr_eq(current, resident))
        {
            self.committed.store(Some(Arc::clone(resident)));
        }
    }

    fn committed_state(&self) -> Result<Arc<BackendState>, BackendError> {
        if self.state.is_poisoned() {
            return Err(BackendError::new(
                ErrorCode::WorkerFailed,
                "registry ownership is poisoned",
            ));
        }
        self.committed.load_full().ok_or_else(|| {
            BackendError::new(
                ErrorCode::ReadFailed,
                "committed registry authority is unavailable",
            )
        })
    }

    fn write_committed(&self, generation: &str, next: &BackendState) -> Result<(), MigrationError> {
        write_document(&self.paths, generation, next).inspect_err(|_| {
            // A failed receipt can follow rename. Do not keep granting from
            // the old revision until the durable owner has been re-observed.
            self.committed.store(None);
        })
    }

    /// Re-persist the current in-memory registry durably and report its
    /// revision. Registry mutations already persist synchronously, so this is
    /// the explicit flush the close path uses to make the owner durable before
    /// reporting persistence completion. It performs a real synced write, not
    /// a fabricated success.
    pub fn flush(&self) -> Result<u64, BackendError> {
        let mut guard = self.state.lock_or_recover();
        let AdapterState { generation, state } = &mut *guard;
        let _write_guard = SPLIT_STORE_WRITE_LOCK.write().map_err(|_| {
            BackendError::new(ErrorCode::WriteFailed, "split-state write lock is poisoned")
        })?;
        let current = self.read_current(generation)?;
        self.write_committed(generation, &current)
            .map_err(|error| {
                BackendError::new(
                    ErrorCode::WriteFailed,
                    format!("failed to flush registry: {error}"),
                )
            })?;
        self.adopt_committed(state, current);
        Ok(state.revision)
    }

    pub fn key(&self) -> &WorkspaceRegistryKey {
        &self.backend_key
    }

    pub fn matches_address(
        &self,
        paths: &SplitStorePaths,
        generation: &str,
        backend: &BackendId,
    ) -> bool {
        self.paths.root() == paths.root()
            && self.backend_key.generation == generation
            && &self.backend_key.backend_id == backend
    }

    pub fn backend_state_snapshot(&self) -> Result<BackendState, BackendError> {
        self.with_current_state(Clone::clone)
    }

    pub fn snapshot(&self) -> RegistrySnapshot {
        let state = self.state.lock_or_recover();
        RegistrySnapshot {
            version: Some(RegistryVersion {
                generation: state.generation.clone(),
                revision: state.state.revision,
            }),
            projects: state.state.projects.values().cloned().collect(),
            archived_projects: state.state.archived_projects.clone(),
            host_name: state.state.host_name.clone(),
            workspaces: state
                .state
                .workspaces
                .values()
                .filter(|row| !state.state.archived_workspaces.contains(&row.id))
                .cloned()
                .collect(),
            workspace_naming: state
                .state
                .workspace_naming
                .iter()
                .filter(|(id, _)| !state.state.archived_workspaces.contains(*id))
                .map(|(id, naming)| (id.clone(), naming.clone()))
                .collect(),
        }
    }

    pub fn try_snapshot(&self) -> Result<RegistryAccess<RegistrySnapshot>, BackendError> {
        Ok(match self.try_snapshot_with_revision()? {
            RegistryAccess::Ready((_, snapshot)) => RegistryAccess::Ready(snapshot),
            RegistryAccess::WouldBlock => RegistryAccess::WouldBlock,
        })
    }

    /// Snapshot and revision from the same actual nonblocking registry read.
    pub fn try_snapshot_with_revision(
        &self,
    ) -> Result<RegistryAccess<(u64, RegistrySnapshot)>, BackendError> {
        let state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => return Ok(RegistryAccess::WouldBlock),
            Err(TryLockError::Poisoned(_)) => {
                return Err(BackendError::new(
                    ErrorCode::WorkerFailed,
                    "registry ownership is poisoned",
                ));
            }
        };
        Ok(RegistryAccess::Ready((
            state.state.revision,
            RegistrySnapshot {
                version: Some(RegistryVersion {
                    generation: state.generation.clone(),
                    revision: state.state.revision,
                }),
                projects: state.state.projects.values().cloned().collect(),
                archived_projects: state.state.archived_projects.clone(),
                host_name: state.state.host_name.clone(),
                workspaces: state
                    .state
                    .workspaces
                    .values()
                    .filter(|row| !state.state.archived_workspaces.contains(&row.id))
                    .cloned()
                    .collect(),
                workspace_naming: state
                    .state
                    .workspace_naming
                    .iter()
                    .filter(|(id, _)| !state.state.archived_workspaces.contains(*id))
                    .map(|(id, naming)| (id.clone(), naming.clone()))
                    .collect(),
            },
        )))
    }

    pub fn try_registered_access(
        &self,
        id: &WorkspaceId,
    ) -> Result<RegistryAccess<Option<(WorkspaceDefinition, ProjectMetadata)>>, BackendError> {
        let state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => return Ok(RegistryAccess::WouldBlock),
            Err(TryLockError::Poisoned(_)) => {
                return Err(BackendError::new(
                    ErrorCode::WorkerFailed,
                    "registry ownership is poisoned",
                ));
            }
        };
        if state.state.archived_workspaces.contains(id) {
            return Ok(RegistryAccess::Ready(None));
        }
        Ok(RegistryAccess::Ready(
            state.state.workspaces.get(id).and_then(|definition| {
                state
                    .state
                    .projects
                    .get(&definition.project_id)
                    .map(|project| (definition.clone(), project.clone()))
            }),
        ))
    }

    pub fn try_registered(
        &self,
        id: &WorkspaceId,
    ) -> Result<Option<(WorkspaceDefinition, ProjectMetadata)>, BackendError> {
        match self.try_registered_access(id)? {
            RegistryAccess::Ready(registered) => Ok(registered),
            RegistryAccess::WouldBlock => Err(BackendError::new(
                ErrorCode::Busy,
                "registry ownership is contended",
            )),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_lock_registry(&self) -> impl Drop + '_ {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Resolve the root for a history read without taking the writer lock.
    pub fn committed_workspace_root(
        &self,
        id: &WorkspaceId,
    ) -> Result<Option<PathBuf>, BackendError> {
        let state = self.committed_state()?;
        if state.archived_workspaces.contains(id) {
            return Ok(None);
        }
        Ok(state
            .workspaces
            .get(id)
            .map(|workspace| workspace.root().to_path_buf()))
    }

    /// Admit new checkouts only for the same project the Git job reserved.
    pub fn require_active_workspace_project(
        &self,
        id: &WorkspaceId,
        reserved_root: &Path,
    ) -> Result<(), BackendError> {
        let state = self.committed_state()?;
        let workspace = state
            .workspaces
            .get(id)
            .filter(|_| !state.archived_workspaces.contains(id))
            .ok_or_else(|| backend_state_error(BackendStateError::MissingWorkspace))?;
        if workspace.project_id.as_path() != reserved_root {
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "workspace project changed; acquire a new Git reservation",
            ));
        }
        state
            .require_active_project(&workspace.project_id)
            .map_err(backend_state_error)
    }

    pub fn registered(&self, id: &WorkspaceId) -> Option<(WorkspaceDefinition, ProjectMetadata)> {
        let state = self.committed_state().ok()?;
        if state.archived_workspaces.contains(id) {
            return None;
        }
        let definition = state.workspaces.get(id)?;
        let project = state.projects.get(&definition.project_id)?;
        Some((definition.clone(), project.clone()))
    }

    pub fn archived_workspaces(&self) -> (String, u64, Vec<WorkspaceDefinition>) {
        let state = self.state.lock_or_recover();
        let rows = state
            .state
            .archived_workspaces
            .iter()
            .filter_map(|id| state.state.workspaces.get(id).cloned())
            .collect();
        (state.generation.clone(), state.state.revision, rows)
    }

    pub fn set_workspace_archived(
        &self,
        id: &WorkspaceId,
        generation: &str,
        revision: u64,
        archived: bool,
    ) -> Result<(), BackendError> {
        self.mutate(|state| {
            state.mutate(|candidate| {
                if candidate.generation != generation || candidate.revision != revision {
                    return Err(BackendStateError::StaleRegistryRevision);
                }
                if !candidate.workspaces.contains_key(id) {
                    return Err(BackendStateError::MissingWorkspace);
                }
                if archived {
                    candidate.archived_workspaces.insert(id.clone());
                } else {
                    candidate.archived_workspaces.remove(id);
                }
                Ok(())
            })
        })
    }

    /// Apply a registry change to the candidate document, validate it, persist
    /// it, and only then adopt it in memory. A persistence failure leaves the
    /// in-memory registry unchanged.
    fn mutate<T>(
        &self,
        change: impl FnOnce(&mut BackendState) -> Result<T, BackendStateError>,
    ) -> Result<T, BackendError> {
        self.mutate_inner(|state| change(state).map(RegistryMutation::Written))
    }

    fn mutate_inner<T>(
        &self,
        change: impl FnOnce(&mut BackendState) -> Result<RegistryMutation<T>, BackendStateError>,
    ) -> Result<T, BackendError> {
        let mut guard = self.state.lock_or_recover();
        let _write_guard = SPLIT_STORE_WRITE_LOCK.write().map_err(|_| {
            BackendError::new(ErrorCode::WriteFailed, "split-state write lock is poisoned")
        })?;
        let AdapterState { generation, state } = &mut *guard;
        self.mutate_locked(generation, state, change)
    }

    /// Non-blocking variant for background/pump callers that must never wait on
    /// registry or split-store lock contention.
    fn try_mutate_inner<T>(
        &self,
        change: impl FnOnce(&mut BackendState) -> Result<RegistryMutation<T>, BackendStateError>,
    ) -> Result<RegistryAccess<T>, BackendError> {
        let mut guard = match self.state.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => return Ok(RegistryAccess::WouldBlock),
            Err(TryLockError::Poisoned(_)) => {
                return Err(BackendError::new(
                    ErrorCode::WorkerFailed,
                    "registry ownership is poisoned",
                ));
            }
        };
        let _write_guard = match SPLIT_STORE_WRITE_LOCK.try_write() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) => return Ok(RegistryAccess::WouldBlock),
            Err(TryLockError::Poisoned(_)) => {
                return Err(BackendError::new(
                    ErrorCode::WriteFailed,
                    "split-state write lock is poisoned",
                ));
            }
        };
        let AdapterState { generation, state } = &mut *guard;
        self.mutate_locked(generation, state, change)
            .map(RegistryAccess::Ready)
    }

    fn mutate_locked<T>(
        &self,
        generation: &str,
        state: &mut Arc<BackendState>,
        change: impl FnOnce(&mut BackendState) -> Result<RegistryMutation<T>, BackendStateError>,
    ) -> Result<T, BackendError> {
        // The client snapshot writer may have admitted dormant membership
        // since this adapter was opened. Start from the current durable owner.
        let mut candidate = self.read_current(generation)?;
        let original = candidate.clone();
        let outcome = change(&mut candidate).map_err(backend_state_error)?;
        let result = match outcome {
            RegistryMutation::Unchanged(result) => {
                self.adopt_committed(state, candidate);
                return Ok(result);
            }
            RegistryMutation::Written(result) => result,
        };
        if candidate == original {
            self.adopt_committed(state, candidate);
            return Ok(result);
        }
        // Persist before publishing the in-memory change.
        self.write_committed(generation, &candidate)
            .map_err(|error| {
                BackendError::new(
                    ErrorCode::WriteFailed,
                    format!("failed to persist registry: {error}"),
                )
            })?;
        self.adopt_committed(state, candidate);
        Ok(result)
    }

    fn read_current(&self, generation: &str) -> Result<BackendState, BackendError> {
        let activation = crate::persistence::load_activation(&self.paths)
            .map_err(migration_error)?
            .ok_or_else(|| BackendError::new(ErrorCode::NotFound, "no activation manifest"))?;
        if activation.generation != generation
            || activation.backend_id != self.backend_key.backend_id
        {
            self.committed.store(None);
            return Err(BackendError::new(
                ErrorCode::StaleService,
                "registry generation changed",
            ));
        }
        let published = crate::persistence::read_generation(&self.paths, &activation)
            .map_err(migration_error)?;
        Ok(published.backend_state)
    }
}

impl WorkspaceRegistryKey {
    pub fn resource(&self) -> ResourceKey {
        ResourceKey::Backend(self.backend_id.clone())
    }
}

#[cfg(test)]
thread_local! {
    static REGISTRY_WRITE_FAULT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

fn write_document(
    paths: &SplitStorePaths,
    generation: &str,
    state: &BackendState,
) -> Result<(), MigrationError> {
    // Reuse the migration writer so sharded registry writes and activation share
    // one durable protocol (synced temp file, atomic rename, directory sync).
    #[cfg(test)]
    let fault = REGISTRY_WRITE_FAULT.with(|value| value.replace(0));
    #[cfg(test)]
    if fault == 1 {
        return Err(MigrationError::Io("injected before registry write".into()));
    }
    crate::persistence::write_generation_backend_state(paths, generation, state)?;
    #[cfg(test)]
    if fault == 2 {
        return Err(MigrationError::Io(
            "injected lost registry write receipt".into(),
        ));
    }
    Ok(())
}

impl WriteFence for WorkspaceRegistryAdapter {
    fn capture_current_authority(&self) -> Result<CapturedRegistryAuthority, String> {
        WorkspaceRegistryAdapter::capture_current_authority(self).map_err(|e| e.to_string())
    }

    fn run_client_write(&self, write: &mut dyn FnMut()) -> Result<(), String> {
        self.with_client_write(write).map_err(|e| e.to_string())
    }
}

fn backend_state_error(error: BackendStateError) -> BackendError {
    let code = match error {
        BackendStateError::ProvisioningCapacity => ErrorCode::Oversized,
        BackendStateError::TooManyWorkspaces | BackendStateError::TooManySessions => {
            ErrorCode::Unsupported
        }
        BackendStateError::MissingProject | BackendStateError::MissingWorkspace => {
            ErrorCode::NotFound
        }
        BackendStateError::StaleRegistryGeneration => ErrorCode::StaleService,
        BackendStateError::StaleNamingRevision | BackendStateError::StaleRegistryRevision => {
            ErrorCode::StaleRevision
        }
        BackendStateError::ConflictingProvisioning
        | BackendStateError::DuplicateWorkspace
        | BackendStateError::RevisionExhausted
        | BackendStateError::DuplicateSessionOwner
        | BackendStateError::ConflictingSessionBinding
        | BackendStateError::NameMutationRequiresCas
        | BackendStateError::ProjectHasWorkspaces
        | BackendStateError::ProjectArchived => ErrorCode::Rejected,
        BackendStateError::SessionReadCursorMismatch => ErrorCode::Conflict,
        BackendStateError::InvalidProvisioning
        | BackendStateError::InvalidSessionBinding
        | BackendStateError::InvalidSessionReadCursor
        | BackendStateError::InvalidSessionId
        | BackendStateError::InvalidSessionTitle
        | BackendStateError::InvalidHostName
        | BackendStateError::InvalidProject
        | BackendStateError::InvalidWorkspace
        | BackendStateError::InvalidBrowserLinks
        | BackendStateError::InvalidWorkspaceNaming
        | BackendStateError::InvalidGeneration
        | BackendStateError::UnsupportedVersion(_) => ErrorCode::InvalidInput,
        BackendStateError::WorkspaceIdentityMismatch | BackendStateError::WorkspaceRootMismatch => {
            ErrorCode::WrongBackend
        }
    };
    BackendError::new(code, format!("{error:?}"))
}

fn migration_error(error: MigrationError) -> BackendError {
    let code = match error {
        MigrationError::AlreadyActivated(_) => ErrorCode::Rejected,
        MigrationError::InvalidGeneration => ErrorCode::InvalidInput,
        MigrationError::SourceUnreadable(_)
        | MigrationError::Encoding(_)
        | MigrationError::Draft(_)
        | MigrationError::Io(_) => ErrorCode::WriteFailed,
        MigrationError::BackendValidation(_) | MigrationError::ClientValidation(_) => {
            ErrorCode::InvalidInput
        }
    };
    BackendError::new(code, error.to_string())
}
