//! Daemon-owned checkout provisioning for workspaces in an existing project.
use std::path::{Path, PathBuf};

use morino_api::{BackendError, CommandResult, ErrorCode, WorkspaceKey, git::GitMutation};
use morino_domain::workspace::{ProjectId, WorkspaceDefinition, WorkspaceId};
use morino_git::{GitCancellation, GitController};
use morino_wire::{
    catalog::{WireWorkspaceDefinition, WireWorkspaceRegistered},
    error::{WireBackendError, WireErrorCode},
    git::WireGitBranch,
    ids::WireWorkspaceKey,
};

use super::DaemonState;
use crate::backend::git::{
    managed_worktree::{self, ManagedWorktreeSpec},
    options,
};

pub(crate) struct CreatedWorkspaceInfo {
    pub key: WorkspaceKey,
    pub project_id: ProjectId,
    pub name: String,
    pub root: PathBuf,
    pub checkout: Option<PathBuf>,
    pub branch: Option<String>,
    pub placeholder_name: bool,
}

impl DaemonState {
    pub(crate) fn project_branches(
        &self,
        path: &Path,
    ) -> Result<Vec<WireGitBranch>, WireBackendError> {
        let _admission = self.workspace_operation()?;
        let project = ProjectId::from_persisted_path(path)
            .map_err(|error| WireBackendError::invalid(error.to_string()))?;
        self.require_checkout_project(&project)?;
        let key = WorkspaceKey {
            backend: self.service.backend.clone(),
            workspace: WorkspaceId::new(),
        };
        let cancel = GitCancellation::default();
        let controller = GitController::open(key, path, options(), &cancel)
            .map_err(|error| WireBackendError::from(&error))?;
        controller
            .branches(&cancel)
            .map_err(|error| WireBackendError::from(&error))?
            .value
            .iter()
            .map(WireGitBranch::try_from)
            .collect()
    }

    pub(crate) fn register_workspace_with_checkout(
        &self,
        wire: &WireWorkspaceDefinition,
        base: Option<String>,
        placeholder_name: bool,
    ) -> Result<WireWorkspaceRegistered, WireBackendError> {
        if wire.checkout.is_some() {
            return Err(WireBackendError::invalid(
                "Only the daemon can assign a workspace checkout",
            ));
        }
        let Some(base) = base else {
            return self.register_workspace_with_naming(wire, placeholder_name);
        };
        let _admission = self.workspace_operation()?;
        let mut definition = wire.to_api()?;
        if !definition.session_ids.is_empty() {
            return Err(WireBackendError::invalid(
                "A new checkout cannot adopt existing sessions",
            ));
        }
        self.require_checkout_project(&definition.project_id)?;
        let registry = self.member_registry();
        let (checkout, _) = self.prepare_checkout_spec(
            &definition.project_id,
            definition.id.clone(),
            ManagedWorktreeSpec::AutoBranch { base_oid: base },
        )?;
        definition.checkout = Some(checkout.path.clone());
        match registry.register_workspace_with_naming(definition, placeholder_name) {
            Ok(CommandResult::WorkspaceRegistered(key)) => Ok(WireWorkspaceRegistered {
                workspace: WireWorkspaceKey::from(&key),
            }),
            Ok(_) => Err(WireBackendError::unsupported(
                "Unexpected workspace registration result",
            )),
            Err(error) => {
                checkout.rejected(&error)?;
                Err(WireBackendError::from(&error))
            }
        }
    }

    pub(crate) fn create_workspace_managed(
        &self,
        project: &ProjectId,
        title: Option<String>,
        worktree: Option<ManagedWorktreeSpec>,
    ) -> Result<CreatedWorkspaceInfo, WireBackendError> {
        let _admission = self.workspace_operation()?;
        self.require_checkout_project(project)?;
        let normalized_title = title
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let placeholder_name = normalized_title.is_none();
        let name = normalized_title.unwrap_or_else(|| "New workspace".to_owned());
        let workspace_id = WorkspaceId::new();
        let (checkout, branch) = match worktree {
            Some(spec) => {
                let (checkout, branch_name) =
                    self.prepare_checkout_spec(project, workspace_id.clone(), spec)?;
                (Some(checkout), Some(branch_name))
            }
            None => (None, None),
        };
        let checkout_path = checkout.as_ref().map(|entry| entry.path.clone());
        let root = checkout_path
            .clone()
            .unwrap_or_else(|| project.as_path().to_path_buf());
        let definition = WorkspaceDefinition {
            id: workspace_id,
            project_id: project.clone(),
            checkout: checkout_path.clone(),
            name: name.clone(),
            session_ids: Vec::new(),
        };
        let registry = self.member_registry();
        match registry.register_workspace_with_naming(definition, placeholder_name) {
            Ok(CommandResult::WorkspaceRegistered(key)) => Ok(CreatedWorkspaceInfo {
                key,
                project_id: project.clone(),
                name,
                root,
                checkout: checkout_path,
                branch,
                placeholder_name,
            }),
            Ok(_) => Err(WireBackendError::unsupported(
                "Unexpected workspace registration result",
            )),
            Err(error) => {
                if let Some(checkout) = checkout {
                    checkout.rejected(&error)?;
                }
                Err(WireBackendError::from(&error))
            }
        }
    }

    pub(super) fn prepare_checkout(
        &self,
        project: &ProjectId,
        workspace: WorkspaceId,
        base: String,
    ) -> Result<ManagedCheckout, WireBackendError> {
        let (checkout, _) = self.prepare_checkout_spec(
            project,
            workspace,
            ManagedWorktreeSpec::AutoBranch { base_oid: base },
        )?;
        Ok(checkout)
    }

    pub(super) fn prepare_checkout_spec(
        &self,
        project: &ProjectId,
        workspace: WorkspaceId,
        spec: ManagedWorktreeSpec,
    ) -> Result<(ManagedCheckout, String), WireBackendError> {
        let key = WorkspaceKey {
            backend: self.service.backend.clone(),
            workspace,
        };
        let cancel = GitCancellation::default();
        let controller = GitController::open(key, project.as_path(), options(), &cancel)
            .map_err(|error| WireBackendError::from(&error))?;
        let (mutation, path, branch) = managed_worktree::resolve_spec(self, &controller, spec)?;
        controller
            .mutate(mutation, &cancel)
            .map_err(|error| WireBackendError::from(&error))?;
        Ok((ManagedCheckout { controller, path }, branch))
    }

    fn require_checkout_project(&self, project: &ProjectId) -> Result<(), WireBackendError> {
        let snapshot = self.registry_snapshot()?.to_api()?;
        if snapshot.projects.iter().any(|row| &row.id == project) {
            Ok(())
        } else {
            Err(WireBackendError::new(
                WireErrorCode::NotFound,
                "The source project is not registered",
            ))
        }
    }
}

pub(super) struct ManagedCheckout {
    controller: GitController,
    pub(super) path: PathBuf,
}
impl ManagedCheckout {
    pub(super) fn discard(self) -> Result<(), WireBackendError> {
        self.controller
            .mutate(
                GitMutation::RemoveWorktree { path: self.path },
                &GitCancellation::default(),
            )
            .map_err(|e| WireBackendError::from(&e))?;
        Ok(())
    }
    pub(super) fn rejected(self, error: &BackendError) -> Result<(), WireBackendError> {
        // Publication may precede a write failure. Only remove a checkout
        // after a definite rejection before publication.
        if matches!(
            error.code,
            ErrorCode::InvalidInput
                | ErrorCode::Conflict
                | ErrorCode::NotFound
                | ErrorCode::Rejected
                | ErrorCode::Oversized
                | ErrorCode::Unsupported
        ) {
            self.discard().map_err(|cleanup| {
                WireBackendError::invalid(format!("{error}; worktree cleanup failed: {cleanup:?}"))
            })?;
        }
        Ok(())
    }
}
