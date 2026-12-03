//! Project and workspace membership mutations.

use std::path::PathBuf;

use octarium_api::{
    commands::CommandResult,
    error::{BackendError, ErrorCode},
    identity::WorkspaceKey,
};
use octarium_domain::{
    SessionId,
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId},
};
use octarium_sync::PoisonExt;

use super::WorkspaceRegistryAdapter;
use crate::persistence::{BackendStateError, BackendStateV7};

fn active_browser_workspace(
    state: &BackendStateV7,
    workspace: &WorkspaceId,
) -> Result<(), BackendStateError> {
    let definition = state
        .workspaces
        .get(workspace)
        .filter(|_| !state.archived_workspaces.contains(workspace))
        .ok_or(BackendStateError::MissingWorkspace)?;
    state.require_active_project(&definition.project_id)
}

impl WorkspaceRegistryAdapter {
    pub fn browser_links(
        &self,
        workspace: &WorkspaceId,
    ) -> Result<Vec<octarium_domain::workspace::SharedBrowserLink>, BackendError> {
        let state = self.committed_state()?;
        active_browser_workspace(&state, workspace).map_err(super::backend_state_error)?;
        Ok(state
            .browser_links
            .get(workspace)
            .cloned()
            .unwrap_or_default())
    }

    pub fn change_browser_link(
        &self,
        workspace: &WorkspaceId,
        id: octarium_domain::workspace::BrowserTabId,
        expected_revision: Option<u64>,
        url: Option<octarium_domain::workspace::BrowserUrl>,
    ) -> Result<(), BackendError> {
        use octarium_domain::workspace::SharedBrowserLink;
        self.mutate(|state| {
            state.mutate(|candidate| {
                active_browser_workspace(candidate, workspace)?;
                let revision = candidate
                    .revision
                    .checked_add(1)
                    .ok_or(BackendStateError::RevisionExhausted)?;
                let links = candidate
                    .browser_links
                    .entry(workspace.clone())
                    .or_default();
                let position = links.iter().position(|link| link.id == id);
                if position.map(|i| links[i].revision) != expected_revision {
                    return Err(BackendStateError::StaleRegistryRevision);
                }
                match (position, url) {
                    (Some(i), Some(url)) => links[i] = SharedBrowserLink { id, url, revision },
                    (None, Some(url)) => links.push(SharedBrowserLink { id, url, revision }),
                    (Some(i), None) => {
                        links.remove(i);
                    }
                    (None, None) => return Err(BackendStateError::InvalidBrowserLinks),
                }
                if links.is_empty() {
                    candidate.browser_links.remove(workspace);
                }
                Ok(())
            })
        })
    }

    /// Register a project root. Workspaces arrive through `register_workspace`
    /// once the guided page's first prompt names one, so this writes no row a
    /// client did not ask for.
    pub fn register_project(
        &self,
        root: PathBuf,
        display_name: String,
        description: Option<String>,
    ) -> Result<CommandResult, BackendError> {
        let id = ProjectId::from_persisted_path(&root).map_err(|_| {
            BackendError::new(
                ErrorCode::InvalidInput,
                "project root must be an absolute normalized directory",
            )
        })?;
        self.mutate(|state| {
            state.register_project(ProjectMetadata {
                id: id.clone(),
                display_name,
                description,
            })?;
            // Registration stores the normalized metadata; publish that copy.
            let project = state
                .projects
                .get(&id)
                .cloned()
                .ok_or(BackendStateError::InvalidProject)?;
            Ok(CommandResult::ProjectRegistered(project))
        })
    }

    pub fn update_project(&self, project: ProjectMetadata) -> Result<CommandResult, BackendError> {
        self.mutate(|state| {
            state.update_project(
                &project.id,
                project.display_name.clone(),
                project.description.clone(),
            )?;
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })
    }

    /// Compare against the current durable registry and commit only the name.
    pub fn rename_project(
        &self,
        id: &ProjectId,
        expected_generation: &str,
        expected_revision: u64,
        name: String,
    ) -> Result<(String, u64), BackendError> {
        self.mutate(|state| {
            let name = state.rename_project(id, expected_generation, expected_revision, name)?;
            Ok((name, state.revision))
        })
    }

    pub fn host_name(&self) -> Option<String> {
        self.state.lock_or_recover().state.host_name.clone()
    }

    pub fn set_host_name(
        &self,
        generation: &str,
        revision: u64,
        name: String,
    ) -> Result<(), BackendError> {
        self.mutate(|state| state.set_host_name(generation, revision, name))
    }

    pub fn set_project_archived(
        &self,
        id: &ProjectId,
        expected_generation: &str,
        expected_revision: u64,
        archived: bool,
    ) -> Result<(), BackendError> {
        self.mutate(|state| {
            state.set_project_archived(id, expected_generation, expected_revision, archived)
        })
    }

    pub fn remove_project(&self, project: &ProjectId) -> Result<CommandResult, BackendError> {
        self.mutate(|state| {
            state.remove_project(project)?;
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })
    }

    pub fn register_workspace(
        &self,
        definition: WorkspaceDefinition,
    ) -> Result<CommandResult, BackendError> {
        self.mutate(|state| {
            let id = definition.id.clone();
            state.register_workspace(definition)?;
            Ok(CommandResult::WorkspaceRegistered(WorkspaceKey {
                backend: state.backend_id.clone(),
                workspace: id,
            }))
        })
    }

    /// Backend-only provisioning foundation; no API/wire creation route is implied.
    pub fn allocate_placeholder_workspace(
        &self,
        project: &ProjectId,
    ) -> Result<WorkspaceDefinition, BackendError> {
        self.mutate(|state| state.allocate_placeholder_workspace(project))
    }

    /// Caller must supply service-proved acceptance, not a draft or generated title.
    pub fn apply_accepted_workspace_user_text(
        &self,
        accepted: &crate::persistence::AcceptedWorkspaceUserText,
    ) -> Result<crate::persistence::WorkspaceAutoNameOutcome, BackendError> {
        self.mutate(|state| state.apply_accepted_workspace_user_text(accepted))
    }

    pub fn update_workspace(
        &self,
        definition: WorkspaceDefinition,
    ) -> Result<CommandResult, BackendError> {
        self.mutate(|state| {
            state.update_workspace(definition)?;
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })
    }

    /// Read a background dialog's naming fence from the durable generation.
    pub fn workspace_naming(
        &self,
        id: &WorkspaceId,
    ) -> Result<octarium_domain::workspace::WorkspaceNaming, BackendError> {
        let guard = self.state.lock_or_recover();
        let _write_guard = crate::persistence::SPLIT_STORE_WRITE_LOCK
            .lock()
            .map_err(|_| {
                BackendError::new(ErrorCode::WriteFailed, "split-state write lock is poisoned")
            })?;
        self.read_current(&guard.generation)?
            .workspace_naming
            .get(id)
            .cloned()
            .ok_or_else(|| BackendError::new(ErrorCode::NotFound, "workspace is not registered"))
    }

    /// Commit only the name and return its exact durable fence and display value.
    pub fn rename_workspace(
        &self,
        id: &WorkspaceId,
        expected_revision: u64,
        name: String,
    ) -> Result<CommandResult, BackendError> {
        self.mutate(|state| {
            let naming = state.rename_workspace(id, expected_revision, name)?;
            Ok(CommandResult::WorkspaceRenamed {
                workspace: WorkspaceKey {
                    backend: state.backend_id.clone(),
                    workspace: id.clone(),
                },
                name: state.workspaces[id].name.clone(),
                naming,
                revision: state.revision,
            })
        })
    }

    pub fn remove_workspace(&self, id: &WorkspaceId) -> Result<CommandResult, BackendError> {
        self.mutate(|state| {
            state.remove_workspace(id)?;
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })
    }

    pub fn assign_session(
        &self,
        workspace: &WorkspaceId,
        session: SessionId,
    ) -> Result<CommandResult, BackendError> {
        self.mutate(|state| {
            state.assign_session(workspace, session)?;
            Ok(CommandResult::Applied {
                revision: state.revision,
            })
        })
    }
}
