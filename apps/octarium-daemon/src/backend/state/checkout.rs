//! Daemon-owned checkout provisioning for workspaces in an existing project.
use std::path::Path;

use octarium_api::{CommandResult, ErrorCode, WorkspaceKey, git::GitMutation};
use octarium_domain::workspace::{ProjectId, WorkspaceId};
use octarium_git::{GitCancellation, GitController};
use octarium_wire::{
    catalog::{WireWorkspaceDefinition, WireWorkspaceRegistered},
    error::{WireBackendError, WireErrorCode},
    git::WireGitBranch,
    ids::WireWorkspaceKey,
};

use super::DaemonState;
use crate::backend::git::{managed_worktree, options};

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
    ) -> Result<WireWorkspaceRegistered, WireBackendError> {
        if wire.checkout.is_some() {
            return Err(WireBackendError::invalid(
                "Only the daemon can assign a workspace checkout",
            ));
        }
        let Some(base) = base else {
            return self.register_workspace(wire);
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
        let checkout =
            self.prepare_checkout(&definition.project_id, definition.id.clone(), base)?;
        definition.checkout = Some(checkout.path.clone());
        match registry.register_workspace(definition) {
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

    pub(super) fn prepare_checkout(
        &self,
        project: &ProjectId,
        workspace: WorkspaceId,
        base: String,
    ) -> Result<ManagedCheckout, WireBackendError> {
        let key = WorkspaceKey {
            backend: self.service.backend.clone(),
            workspace: workspace,
        };
        let cancel = GitCancellation::default();
        let controller = GitController::open(key, project.as_path(), options(), &cancel)
            .map_err(|error| WireBackendError::from(&error))?;
        let (mutation, path) =
            managed_worktree::resolve(self, &controller, GitMutation::AddManagedWorktree { base })?;
        let path = path.expect("managed checkout resolves to a path");
        controller
            .mutate(mutation, &cancel)
            .map_err(|error| WireBackendError::from(&error))?;
        Ok(ManagedCheckout { controller, path })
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
    pub(super) path: std::path::PathBuf,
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
    pub(super) fn rejected(
        self,
        error: &octarium_api::BackendError,
    ) -> Result<(), WireBackendError> {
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
