//! Session launch admission, native bindings and agent overrides.

use std::{collections::HashMap, num::NonZeroU64, path::PathBuf, sync::TryLockError};

use morino_agent_protocol::{AgentKey, NativeSessionIdentity};
use morino_api::{
    MessageKey, SessionKey, WorkspaceKey,
    commands::CommandResult,
    error::{BackendError, ErrorCode},
    observe::summary::{Attention, Coverage, Inventory, MemberSummary, Work, WorkspaceMembers},
};
use morino_domain::{
    SessionId,
    session::SessionAutoName,
    workspace::{ProjectId, WorkspaceId},
};

use super::{RegistryAccess, RegistryMutation, WorkspaceRegistryAdapter};
use crate::persistence::{
    BackendState, BackendStateError, SPLIT_STORE_WRITE_LOCK, SessionBinding,
    SessionComposerSettings,
};

/// One confirmed resident session's durable read scope and cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionReadSource {
    pub session: SessionKey,
    pub source_epoch: u64,
    pub native_session: SessionId,
    pub read_through: Option<MessageKey>,
}

/// Complete cacheable read index at one durable registry revision.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionReadRegistry {
    pub revision: u64,
    pub sessions: HashMap<SessionId, SessionReadSource>,
}

impl WorkspaceRegistryAdapter {
    /// Current membership in an active workspace, without waiting for a writer.
    pub fn try_active_member_epoch(&self, key: &SessionKey) -> Result<Option<u64>, BackendError> {
        self.with_active_member_epoch(key, |epoch| epoch)
    }

    /// Validate and commit a nonwaiting effect while the membership read is held.
    pub fn with_active_member_epoch<T>(
        &self,
        key: &SessionKey,
        run: impl FnOnce(Option<u64>) -> T,
    ) -> Result<T, BackendError> {
        let state = self.state.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => {
                BackendError::new(ErrorCode::Busy, "registry ownership is contended")
            }
            TryLockError::Poisoned(_) => {
                BackendError::new(ErrorCode::WorkerFailed, "registry ownership is poisoned")
            }
        })?;
        let state = &state.state;
        let workspace = &key.workspace.workspace;
        if key.workspace.backend != self.backend_key.backend_id
            || state.archived_workspaces.contains(workspace)
            || !state
                .workspaces
                .get(workspace)
                .is_some_and(|row| row.session_ids.contains(&key.session))
        {
            return Ok(run(None));
        }
        Ok(run(state
            .session_epochs
            .get(&key.session)
            .copied()
            .filter(|epoch| *epoch != 0)))
    }

    /// Active membership and epochs from the same committed registry read.
    /// No runtime or history load is needed, even for a dormant member.
    pub fn try_member_inventory(
        &self,
        limit: usize,
    ) -> Result<RegistryAccess<Inventory>, BackendError> {
        let state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::WouldBlock) => {
                return Ok(RegistryAccess::WouldBlock);
            }
            Err(TryLockError::Poisoned(_)) => {
                return Err(BackendError::new(
                    ErrorCode::WorkerFailed,
                    "registry ownership is poisoned",
                ));
            }
        };
        let mut remaining = limit;
        let mut workspaces = Vec::new();
        for row in state
            .state
            .workspaces
            .values()
            .filter(|row| !state.state.archived_workspaces.contains(&row.id))
        {
            remaining = remaining
                .checked_sub(1 + row.session_ids.len())
                .ok_or_else(|| {
                    BackendError::new(
                        ErrorCode::Oversized,
                        "member inventory exceeds its observation budget",
                    )
                })?;
            let workspace = WorkspaceKey {
                backend: self.backend_key.backend_id.clone(),
                workspace: row.id.clone(),
            };
            let mut members = Vec::new();
            for id in &row.session_ids {
                let Some(epoch) = state
                    .state
                    .session_epochs
                    .get(id)
                    .copied()
                    .and_then(NonZeroU64::new)
                else {
                    continue;
                };
                let session = SessionKey {
                    workspace: workspace.clone(),
                    session: id.clone(),
                };
                if morino_api::observe::summary::validate_member(&workspace, &session).is_err() {
                    continue;
                }
                members.push(MemberSummary {
                    session,
                    membership_epoch: epoch,
                    work: Work::Unknown,
                    attention: Attention {
                        permission: false,
                        input: false,
                    },
                    outcome_preview: None,
                });
            }
            workspaces.push(WorkspaceMembers {
                workspace,
                coverage: if members.len() == row.session_ids.len() {
                    Coverage::Complete
                } else {
                    Coverage::Partial
                },
                members,
            });
        }
        Ok(RegistryAccess::Ready(Inventory { workspaces }))
    }

    pub fn project_agent(
        &self,
        project: &ProjectId,
        default_agent: &str,
    ) -> Result<String, BackendError> {
        let state = self.committed_state()?;
        if !state.projects.contains_key(project) {
            return Err(BackendError::new(
                ErrorCode::NotFound,
                "project is not registered",
            ));
        }
        Ok(state
            .project_agents
            .get(project)
            .cloned()
            .unwrap_or_else(|| default_agent.into()))
    }

    pub fn set_project_agent(
        &self,
        project: &ProjectId,
        agent: String,
        default_agent: &str,
    ) -> Result<CommandResult, BackendError> {
        self.mutate(|state| {
            state.mutate(|candidate| {
                if !candidate.projects.contains_key(project) {
                    return Err(BackendStateError::InvalidProject);
                }
                for session in candidate
                    .workspaces
                    .values()
                    .flat_map(|workspace| workspace.session_ids.iter())
                {
                    candidate
                        .session_agents
                        .entry(session.clone())
                        .or_insert_with(|| default_agent.into());
                }
                candidate.project_agents.insert(project.clone(), agent);
                Ok(())
            })?;
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })
    }
    pub fn session_agent(
        &self,
        workspace: &WorkspaceId,
        id: &SessionId,
        default_agent: &str,
    ) -> Result<Option<String>, BackendError> {
        let state = self.committed_state()?;
        let definition = state
            .workspaces
            .get(workspace)
            .ok_or_else(|| BackendError::new(ErrorCode::NotFound, "workspace is not registered"))?;
        if let Some(owner) = state.session_owner(id) {
            if owner != workspace {
                return Err(BackendError::new(
                    ErrorCode::Rejected,
                    "session belongs to another workspace",
                ));
            }
            return Ok(Some(
                state
                    .session_agents
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| default_agent.into()),
            ));
        }
        let _ = definition;
        Ok(None)
    }
    /// Retention atomically admits membership and immutable adapter ownership.
    /// Discovery supplies provenance, never a replacement for an existing owner.
    pub fn bind_session_agent(
        &self,
        workspace: &WorkspaceId,
        id: SessionId,
        discovered: Option<&str>,
        default_agent: &str,
    ) -> Result<String, BackendError> {
        self.bind_session_launch(workspace, id, discovered, default_agent)
            .map(|(agent, _)| agent)
    }

    /// Returns the workspace's persisted open session IDs in membership order.
    pub fn open_workspace_sessions(
        &self,
        workspace: &WorkspaceId,
    ) -> Result<Vec<SessionId>, BackendError> {
        self.with_current_state(|state| {
            if state.archived_workspaces.contains(workspace) {
                return Vec::new();
            }
            let Some(definition) = state.workspaces.get(workspace) else {
                return Vec::new();
            };
            definition
                .session_ids
                .iter()
                .filter(|id| state.open_sessions.contains(*id))
                .cloned()
                .collect()
        })
    }

    /// Marks an existing workspace member open without changing its membership
    /// epoch or agent binding. Returns `false` if already open or unowned.
    pub fn mark_session_open(
        &self,
        workspace: &WorkspaceId,
        id: &SessionId,
    ) -> Result<bool, BackendError> {
        self.mutate_inner(|state| {
            if state.session_owner(id) != Some(workspace) || state.open_sessions.contains(id) {
                return Ok(RegistryMutation::Unchanged(false));
            }
            state.mutate(|candidate| {
                candidate.open_sessions.insert(id.clone());
                Ok(())
            })?;
            Ok(RegistryMutation::Written(true))
        })
    }

    /// Marks an existing workspace member closed while retaining membership,
    /// agent binding, read cursor and history metadata. Returns `false` if
    /// already closed or unowned.
    pub fn mark_session_closed(
        &self,
        workspace: &WorkspaceId,
        id: &SessionId,
    ) -> Result<bool, BackendError> {
        self.mutate_inner(|state| {
            if state.session_owner(id) != Some(workspace) || !state.open_sessions.contains(id) {
                return Ok(RegistryMutation::Unchanged(false));
            }
            state.mutate(|candidate| {
                candidate.open_sessions.remove(id);
                Ok(())
            })?;
            Ok(RegistryMutation::Written(true))
        })
    }

    pub fn bind_session_launch(
        &self,
        workspace: &WorkspaceId,
        id: SessionId,
        discovered: Option<&str>,
        default_agent: &str,
    ) -> Result<(String, u64), BackendError> {
        self.mutate_inner(|state| {
            if state.session_owner(&id) == Some(workspace)
                && let Some(current_agent) = state.session_agents.get(&id).map(String::as_str)
                && discovered.is_none_or(|key| key == current_agent)
                && let Some(epoch) = state.session_epochs.get(&id).copied().filter(|e| *e != 0)
                && state.open_sessions.contains(&id)
            {
                return Ok(RegistryMutation::Unchanged((
                    current_agent.to_owned(),
                    epoch,
                )));
            }
            let mut bound = None;
            state.mutate(|candidate| {
                let agent = if let Some(owner) = candidate.session_owner(&id) {
                    if owner != workspace {
                        return Err(BackendStateError::DuplicateSessionOwner);
                    }
                    let agent = candidate
                        .session_agents
                        .get(&id)
                        .map(String::as_str)
                        .unwrap_or(default_agent);
                    if discovered.is_some_and(|key| key != agent) {
                        return Err(BackendStateError::DuplicateSessionOwner);
                    }
                    agent.to_owned()
                } else {
                    let definition = candidate
                        .workspaces
                        .get(workspace)
                        .ok_or(BackendStateError::InvalidProject)?;
                    let agent = discovered
                        .or_else(|| {
                            candidate
                                .project_agents
                                .get(&definition.project_id)
                                .map(String::as_str)
                        })
                        .unwrap_or(default_agent)
                        .to_owned();
                    candidate.assign_session(workspace, id.clone())?;
                    agent
                };
                candidate.session_agents.insert(id.clone(), agent.clone());
                candidate.open_sessions.insert(id.clone());
                bound = Some(agent);
                Ok(())
            })?;
            let revision = state.session_epochs.get(&id).copied().unwrap_or(0);
            Ok(RegistryMutation::Written((
                bound.expect("successful session binding"),
                revision,
            )))
        })
    }
    /// Nonwaiting resident check before retaining a reserved fresh owner. This
    /// grants no launch permission: the background launch must independently
    /// revalidate the durable member with `bind_fresh_session_launch`.
    pub fn check_fresh_session_member(
        &self,
        workspace: &WorkspaceId,
        id: &SessionId,
        agent: &str,
        expected_epoch: u64,
    ) -> Result<(), BackendError> {
        let guard = self.state.try_lock().map_err(|_| {
            BackendError::new(ErrorCode::Busy, "fresh session registry is unavailable")
        })?;
        if expected_epoch == 0
            || guard.state.session_owner(id) != Some(workspace)
            || guard.state.session_epochs.get(id) != Some(&expected_epoch)
            || guard.state.session_agents.get(id).map(String::as_str) != Some(agent)
            || guard.state.session_bindings.contains_key(id)
        {
            return Err(super::backend_state_error(
                BackendStateError::ConflictingSessionBinding,
            ));
        }
        Ok(())
    }

    /// Admit a new process for an already reserved member. Unlike ordinary
    /// binding, this cannot create membership, change its agent, or resume a
    /// confirmed native source. Validation reads the current durable document
    /// under the same registry writer locks as all ownership transitions.
    pub fn bind_fresh_session_launch(
        &self,
        workspace: &WorkspaceId,
        id: &SessionId,
        agent: &str,
        expected_epoch: u64,
    ) -> Result<(String, u64), BackendError> {
        self.mutate_inner(|state| {
            if expected_epoch == 0
                || state.session_owner(id) != Some(workspace)
                || state.session_epochs.get(id) != Some(&expected_epoch)
                || state.session_agents.get(id).map(String::as_str) != Some(agent)
                || state.session_bindings.contains_key(id)
            {
                return Err(BackendStateError::ConflictingSessionBinding);
            }
            Ok(RegistryMutation::Unchanged((
                agent.to_owned(),
                expected_epoch,
            )))
        })
    }

    /// Creates a fresh immutable session owner and updates its project's default
    /// in one durable registry revision. Existing session ownership is unchanged.
    pub fn bind_new_session_with_project_agent(
        &self,
        workspace: &WorkspaceId,
        id: SessionId,
        agent: &str,
        default_agent: &str,
    ) -> Result<(String, u64), BackendError> {
        let mut epoch = 0;
        self.mutate(|state| {
            state.mutate(|candidate| {
                if candidate.session_owner(&id).is_some() {
                    return Err(BackendStateError::DuplicateSessionOwner);
                }
                let project = candidate
                    .workspaces
                    .get(workspace)
                    .ok_or(BackendStateError::MissingWorkspace)?
                    .project_id
                    .clone();
                candidate.require_active_project(&project)?;
                // Missing session owners must be frozen before changing any
                // inherited project preference, never rebound to today's choice.
                for session in candidate
                    .workspaces
                    .values()
                    .flat_map(|definition| definition.session_ids.iter())
                {
                    candidate
                        .session_agents
                        .entry(session.clone())
                        .or_insert_with(|| default_agent.to_owned());
                }
                candidate.project_agents.insert(project, agent.to_owned());
                candidate
                    .workspaces
                    .get_mut(workspace)
                    .expect("validated workspace")
                    .session_ids
                    .push(id.clone());
                candidate
                    .session_agents
                    .insert(id.clone(), agent.to_owned());
                candidate.open_sessions.insert(id.clone());
                // BackendStateV1::mutate validates membership, capacity and
                // agent identities before publishing this single candidate.
                Ok(())
            })?;
            epoch = state.session_epochs[&id];
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })?;
        Ok((agent.to_owned(), epoch))
    }

    /// Called by the owning session service before a fresh resident can launch.
    /// The membership fence prevents an old selection from changing newer ownership.
    pub fn switch_draft_session_agent(
        &self,
        workspace: &WorkspaceId,
        id: &SessionId,
        expected_epoch: u64,
        agent: &str,
    ) -> Result<u64, BackendError> {
        let mut epoch = 0;
        self.mutate(|state| {
            state.mutate(|candidate| {
                if candidate.session_owner(id) != Some(workspace)
                    || candidate.session_epochs.get(id) != Some(&expected_epoch)
                    || candidate.session_bindings.contains_key(id)
                {
                    return Err(BackendStateError::ConflictingSessionBinding);
                }
                candidate
                    .session_agents
                    .insert(id.clone(), agent.to_owned());
                Ok(())
            })?;
            epoch = state.session_epochs[id];
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })?;
        Ok(epoch)
    }

    pub fn find_native_binding(
        &self,
        agent: &AgentKey,
        native: &SessionId,
    ) -> Option<SessionBinding> {
        self.state
            .lock()
            .ok()?
            .state
            .session_bindings
            .values()
            .find(|binding| binding.agent == *agent && binding.native.session_id == *native)
            .cloned()
    }
    /// Capture the project, binding and membership epoch from one committed
    /// registry revision, independently of the writer lock.
    pub fn try_history_binding(
        &self,
        workspace: &WorkspaceId,
        id: &SessionId,
    ) -> Result<Option<(u64, SessionBinding, ProjectId, PathBuf)>, BackendError> {
        let state = self.committed_state()?;
        // Admitted bindings already enforce membership, owner and workspace
        // consistency. Also require a nonzero epoch to fence remove/re-add.
        Ok(state.session_bindings.get(id).and_then(|binding| {
            if &binding.workspace_id != workspace || state.archived_workspaces.contains(workspace) {
                return None;
            }
            let workspace_def = state.workspaces.get(workspace)?;
            let epoch = state
                .session_epochs
                .get(id)
                .copied()
                .filter(|epoch| *epoch != 0)?;
            Some((
                epoch,
                binding.clone(),
                workspace_def.project_id.clone(),
                workspace_def.root().to_path_buf(),
            ))
        }))
    }

    /// Lock-free read of a session's committed membership epoch from the
    /// latest durable snapshot (never contends with concurrent disk mutations).
    pub fn committed_session_epoch(&self, id: &SessionId) -> Result<Option<u64>, BackendError> {
        let state = self.committed_state()?;
        Ok(state.session_epochs.get(id).copied())
    }

    /// Lock-free read of a session's committed agent binding from the latest
    /// durable snapshot (never contends with concurrent disk mutations).
    pub fn committed_session_agent(&self, id: &SessionId) -> Result<Option<String>, BackendError> {
        let state = self.committed_state()?;
        Ok(state.session_agents.get(id).cloned())
    }

    pub fn session_binding(&self, id: &SessionId) -> Option<SessionBinding> {
        self.committed_state()
            .ok()?
            .session_bindings
            .get(id)
            .cloned()
    }

    /// Current durable membership epoch, including sessions whose native
    /// identity has not been confirmed yet. Absence never grants read authority.
    pub fn session_membership_epoch(&self, id: &SessionId) -> Result<Option<u64>, BackendError> {
        self.with_current_state(|state| {
            state.session_owner(id)?;
            state
                .session_epochs
                .get(id)
                .copied()
                .filter(|epoch| *epoch != 0)
        })
    }

    /// Confirmed membership epoch and immutable native identity for a session.
    /// Reads the latest durable registry so a service never clones the whole
    /// registry merely to publish a native cursor.
    pub fn session_read_scope(
        &self,
        id: &SessionId,
    ) -> Result<Option<(u64, SessionId)>, BackendError> {
        self.with_current_state(|state| {
            let epoch = *state.session_epochs.get(id)?;
            if epoch == 0 {
                return None;
            }
            state
                .session_bindings
                .get(id)
                .map(|binding| (epoch, binding.native.session_id.clone()))
        })
    }

    /// Latest durable client read cursor, never a stale in-memory default.
    pub fn session_read_cursor(&self, id: &SessionId) -> Result<Option<MessageKey>, BackendError> {
        self.with_current_state(|state| state.session_read_cursors.get(id).cloned())
    }

    /// Complete index of confirmed session read scopes and cursors from one
    /// latest durable registry read. Sessions without a confirmed binding or a
    /// nonzero launch epoch are not read sources.
    pub fn session_read_registry(&self) -> Result<SessionReadRegistry, BackendError> {
        self.with_current_state(|state| self.project_session_read_registry(state))
    }

    /// A periodic refresh may yield to a writer; it must not stall the service
    /// loop that admits and publishes history pages. Command reads stay exact.
    pub fn try_refresh_session_read_registry(&self) -> Option<SessionReadRegistry> {
        let mut guard = self.state.try_lock().ok()?;
        let _write = SPLIT_STORE_WRITE_LOCK.try_read().ok()?;
        let current = self.read_current(&guard.generation).ok()?;
        self.adopt_committed(&mut guard.state, current);
        Some(self.project_session_read_registry(&guard.state))
    }

    fn project_session_read_registry(&self, state: &BackendState) -> SessionReadRegistry {
        SessionReadRegistry {
            revision: state.revision,
            sessions: state
                .session_bindings
                .iter()
                .filter_map(|(id, binding)| {
                    let source_epoch = *state.session_epochs.get(id)?;
                    if source_epoch == 0 {
                        return None;
                    }
                    Some((
                        id.clone(),
                        SessionReadSource {
                            session: SessionKey {
                                workspace: WorkspaceKey {
                                    backend: self.backend_key.backend_id.clone(),
                                    workspace: binding.workspace_id.clone(),
                                },
                                session: id.clone(),
                            },
                            source_epoch,
                            native_session: binding.native.session_id.clone(),
                            read_through: state.session_read_cursors.get(id).cloned(),
                        },
                    ))
                })
                .collect(),
        }
    }

    /// Capture preferences with the same membership fence used for later writes.
    pub fn session_composer(
        &self,
        id: &SessionId,
    ) -> Result<Option<(u64, Option<SessionComposerSettings>)>, BackendError> {
        self.with_current_state(|state| {
            let epoch = *state.session_epochs.get(id).filter(|epoch| **epoch != 0)?;
            Some((epoch, state.session_composer.get(id).cloned()))
        })
    }

    pub fn set_session_composer(
        &self,
        id: &SessionId,
        epoch: u64,
        settings: SessionComposerSettings,
    ) -> Result<(), BackendError> {
        self.mutate(|state| {
            if epoch == 0 || state.session_epochs.get(id) != Some(&epoch) {
                return Err(BackendStateError::ConflictingSessionBinding);
            }
            if state.session_composer.get(id) == Some(&settings) {
                return Ok(());
            }
            state.mutate(|candidate| {
                candidate.session_composer.insert(id.clone(), settings);
                Ok(())
            })
        })
    }

    pub fn session_title(&self, id: &SessionId) -> Result<Option<String>, BackendError> {
        self.with_current_state(|state| state.session_titles.get(id).cloned())
    }

    pub fn session_auto_name(
        &self,
        id: &SessionId,
    ) -> Result<Option<SessionAutoName>, BackendError> {
        self.with_current_state(|state| state.session_auto_names.get(id).cloned())
    }

    pub fn set_session_title(
        &self,
        id: &SessionId,
        name: Option<String>,
    ) -> Result<CommandResult, BackendError> {
        self.mutate_inner(|state| {
            let changed = state.set_session_title(id, name)?;
            let result = CommandResult::Applied {
                revision: state.revision,
            };
            Ok(if changed {
                RegistryMutation::Written(result)
            } else {
                RegistryMutation::Unchanged(result)
            })
        })
    }

    /// Compare-and-set one read cursor inside the registry write protocol.
    /// A mismatch is rejected; an identical retry is an idempotent no-op.
    pub fn compare_and_set_session_read_cursor(
        &self,
        id: &SessionId,
        expected: Option<&MessageKey>,
        next: MessageKey,
    ) -> Result<CommandResult, BackendError> {
        self.mutate_inner(|state| {
            let current = state.session_read_cursors.get(id).cloned();
            if current.as_ref() != expected {
                return Err(BackendStateError::SessionReadCursorMismatch);
            }
            if current.as_ref() == Some(&next) {
                return Ok(RegistryMutation::Unchanged(CommandResult::Applied {
                    revision: state.revision,
                }));
            }
            let revision = state.set_session_read_cursor(id.clone(), next.clone())?;
            Ok(RegistryMutation::Written(CommandResult::Applied {
                revision,
            }))
        })
    }

    pub(super) fn with_current_state<T>(
        &self,
        read: impl FnOnce(&BackendState) -> T,
    ) -> Result<T, BackendError> {
        let mut guard = self.state.lock().map_err(|_| {
            BackendError::new(ErrorCode::ReadFailed, "registry state lock is poisoned")
        })?;
        let current = self.read_current(&guard.generation)?;
        self.adopt_committed(&mut guard.state, current);
        Ok(read(&guard.state))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn confirm_session_binding(&self, binding: SessionBinding) -> Result<(), BackendError> {
        self.mutate(|state| {
            state.bind_native(binding)?;
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })?;
        Ok(())
    }

    pub fn confirm_session_launch(
        &self,
        binding: SessionBinding,
        revision: u64,
    ) -> Result<(), BackendError> {
        self.confirm_launch(binding, revision, false)
    }

    /// Commit only a new native binding for the exact fresh member. Even an
    /// identical concurrent confirmation is not this launch’s receipt.
    pub fn confirm_fresh_session_launch(
        &self,
        binding: SessionBinding,
        revision: u64,
    ) -> Result<(), BackendError> {
        self.confirm_launch(binding, revision, true)
    }

    fn confirm_launch(
        &self,
        binding: SessionBinding,
        revision: u64,
        fresh: bool,
    ) -> Result<(), BackendError> {
        self.mutate(|state| {
            if fresh && (revision == 0 || state.session_bindings.contains_key(&binding.session_id))
            {
                return Err(BackendStateError::ConflictingSessionBinding);
            }
            if state
                .session_epochs
                .get(&binding.session_id)
                .copied()
                .unwrap_or(0)
                != revision
            {
                return Err(BackendStateError::ConflictingSessionBinding);
            }
            state.bind_native(binding)?;
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })?;
        Ok(())
    }

    /// Retention claims exact local ownership and native identity atomically.
    pub fn admit_native_sessions(
        &self,
        workspace: &WorkspaceId,
        candidates: Vec<(SessionId, AgentKey, NativeSessionIdentity)>,
    ) -> Result<Vec<SessionId>, BackendError> {
        let mut locals = Vec::with_capacity(candidates.len());
        self.mutate(|state| {
            state.mutate(|candidate| {
                for (proposed, agent, native) in candidates {
                    if let Some(binding) = candidate.session_bindings.values().find(|binding| {
                        binding.agent == agent && binding.native.session_id == native.session_id
                    }) {
                        if binding.workspace_id != *workspace
                            || binding.native != native
                            || binding.session_id != proposed
                        {
                            return Err(BackendStateError::ConflictingSessionBinding);
                        }
                        locals.push(binding.session_id.clone());
                    } else {
                        if candidate.session_bindings.contains_key(&proposed)
                            || candidate
                                .session_agents
                                .get(&proposed)
                                .is_some_and(|owner| owner != agent.as_str())
                        {
                            return Err(BackendStateError::ConflictingSessionBinding);
                        }
                        candidate.retain_native_session_member(workspace, proposed.clone())?;
                        candidate
                            .session_agents
                            .insert(proposed.clone(), agent.as_str().to_owned());
                        candidate.session_bindings.insert(
                            proposed.clone(),
                            SessionBinding::new(proposed.clone(), workspace.clone(), agent, native),
                        );
                        locals.push(proposed);
                    }
                }
                Ok(())
            })?;
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })?;
        Ok(locals)
    }
}

#[cfg(test)]
mod committed_epoch_tests {
    use std::fs;

    use morino_domain::SessionId;
    use tempfile::tempdir;

    use super::super::tests::{open, register_project_with_workspace};

    #[test]
    fn committed_session_epoch_reads_without_waiting_on_state_mutex() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(&root).unwrap();
        let (adapter, _paths) = open(dir.path(), "gen-committed-epoch");
        let workspace =
            register_project_with_workspace(&adapter, root, "Committed epoch project", None);
        let session = SessionId::new("codex-session");
        let (_, epoch) = adapter
            .bind_session_launch(&workspace.id, session.clone(), Some("codex"), "codex")
            .unwrap();

        // Hold the writer mutex directly: capture_current_authority would fail
        // with Busy, while committed_session_epoch stays lock-free.
        let _guard = adapter.state.lock().unwrap();
        assert_eq!(
            adapter.committed_session_epoch(&session).unwrap(),
            Some(epoch)
        );
        assert_eq!(
            adapter
                .committed_session_epoch(&SessionId::new("missing"))
                .unwrap(),
            None
        );
    }
}
