//! Workspace release preparation, validation and commit handlers.
//!
//! A workspace release captures every runtime lease and opening before commit; each later step
//! revalidates the capture instead of trusting the prepared draft.

use octarium_api::{
    BackendError, ErrorCode,
    commands::{CommandResult, ReleasePreparation},
    identity::{PreparationToken, RuntimeLease, SessionKey, WorkspaceKey},
    queries::QueryResult,
    snapshots::ReleaseProgress,
};

use crate::backend::LocalBackendWorker;
use crate::backend::state::WorkspaceReleasePreparation;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn prepare_workspace_release(
        &mut self,
        workspace: WorkspaceKey,
    ) -> Result<CommandResult, BackendError> {
        self.validate_workspace(&workspace)?;
        self.ensure_preparation_capacity()?;
        let registry = self.state.services.registry.capture_release_authority()?;
        // Capture exactly the generations the retained sessions own now. Commit
        // revalidates them, so a session that starts or exits in between cannot
        // satisfy the captured leases.
        let leases: Vec<RuntimeLease> = self
            .state
            .sessions
            .sessions
            .keys()
            .filter_map(|id| self.state.services.runtime.lease(id))
            .collect();
        // Preflight the complete membership before invalidating any owner.
        let captures = self
            .state
            .sessions
            .sessions
            .keys()
            .map(|id| {
                self.capture_release_session(&SessionKey {
                    workspace: workspace.clone(),
                    session: id.clone(),
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.apply_workspace_release_draft(workspace, leases, captures, registry)
    }

    pub(in crate::backend) fn apply_workspace_release_draft(
        &mut self,
        workspace: WorkspaceKey,
        leases: Vec<RuntimeLease>,
        captures: Vec<crate::backend::lifecycle::SessionCapture>,
        registry: octarium_api::commands::CapturedRegistryAuthority,
    ) -> Result<CommandResult, BackendError> {
        self.state
            .services
            .registry
            .with_release_authority(&registry, || Ok(()))?;
        self.ensure_preparation_capacity()?;
        let token = self.allocate_preparation();
        let before: Vec<_> = captures
            .iter()
            .map(|capture| (capture.key.clone(), capture.opening_epoch()))
            .collect();
        self.state.lifecycle.workspace_releases.insert(
            token.sequence,
            WorkspaceReleasePreparation {
                workspace: workspace.clone(),
                leases: leases.clone(),
                captures: Vec::new(),
                openings: Vec::new(),
                registry: registry.clone(),
                token: token.clone(),
                approved: false,
                committed: false,
                terminal: None,
                observers: Vec::new(),
                progress: ReleaseProgress {
                    pending: leases.clone(),
                    released: Vec::new(),
                    failures: Vec::new(),
                },
            },
        );
        self.invalidate_workspace_opening(&workspace);
        for id in self.state.sessions.sessions.keys() {
            self.state.services.runtime.cancel_recovery(id);
            self.state.services.runtime.withdraw_reserved_prompt(id);
        }
        let ids: Vec<_> = self.state.sessions.prompts.keys().cloned().collect();
        for id in ids {
            self.reject_prompt(&id, ErrorCode::Rejected, "Workspace release is prepared");
        }
        let captures = captures
            .into_iter()
            .map(|capture| self.refresh_preparation_capture(capture))
            .collect::<Result<Vec<_>, _>>();
        let captures = match captures {
            Ok(captures) => captures,
            Err(error) => {
                self.state
                    .lifecycle
                    .workspace_releases
                    .remove(&token.sequence);
                return Err(error);
            }
        };
        let openings: Vec<_> = before
            .into_iter()
            .zip(&captures)
            .map(|((session, before), after)| {
                assert_eq!(
                    session, after.key,
                    "refresh preserves original capture membership"
                );
                octarium_api::commands::PreparedOpening {
                    lease: leases
                        .iter()
                        .find(|lease| lease.session == session)
                        .cloned(),
                    session,
                    before,
                    after: after.opening_epoch(),
                }
            })
            .collect();
        self.state
            .lifecycle
            .workspace_releases
            .get_mut(&token.sequence)
            .expect("prepared token")
            .openings = openings.clone();
        self.state
            .lifecycle
            .workspace_releases
            .get_mut(&token.sequence)
            .expect("prepared token")
            .captures = captures;
        let ids: Vec<_> = self.state.sessions.ids().cloned().collect();
        for id in ids {
            self.state.interaction.editor_text.invalidate(&id);
            if let Err(error) = self.publish_session(&id) {
                self.state
                    .lifecycle
                    .workspace_releases
                    .remove(&token.sequence);
                return Err(error);
            }
        }
        Ok(CommandResult::Prepared(ReleasePreparation {
            token,
            leases,
            openings,
            registry,
        }))
    }

    pub(in crate::backend) fn validate_workspace_release(
        &mut self,
        token: PreparationToken,
    ) -> Result<QueryResult, BackendError> {
        self.validate_release_token(&token)?;
        self.validate_workspace_capture(token.sequence)?;
        let preparation = self
            .state
            .lifecycle
            .workspace_releases
            .get(&token.sequence)
            .ok_or_else(|| {
                BackendError::new(ErrorCode::NotFound, "no workspace release for this token")
            })?;
        Ok(QueryResult::ReleaseValidated(ReleasePreparation {
            token,
            leases: preparation.leases.clone(),
            openings: preparation.openings.clone(),
            registry: preparation.registry.clone(),
        }))
    }

    pub(in crate::backend) fn approve_workspace_release(
        &mut self,
        token: PreparationToken,
        leases: Vec<RuntimeLease>,
    ) -> Result<CommandResult, BackendError> {
        self.validate_release_token(&token)?;
        self.validate_workspace_capture(token.sequence)?;
        let preparation = self
            .state
            .lifecycle
            .workspace_releases
            .get(&token.sequence)
            .ok_or_else(|| {
                BackendError::new(ErrorCode::NotFound, "no workspace release for this token")
            })?;
        if preparation.leases != leases {
            return Err(BackendError::new(
                ErrorCode::StaleGeneration,
                "approved leases do not match the prepared release",
            ));
        }
        self.state
            .lifecycle
            .workspace_releases
            .get_mut(&token.sequence)
            .expect("validated token")
            .approved = true;
        Ok(CommandResult::Applied { revision: 0 })
    }

    pub(in crate::backend) fn cancel_workspace_release(
        &mut self,
        token: PreparationToken,
    ) -> Result<CommandResult, BackendError> {
        self.validate_release_token(&token)?;
        if let Some(preparation) = self.state.lifecycle.workspace_releases.get(&token.sequence)
            && preparation.committed
        {
            return Err(BackendError::new(
                if preparation.terminal.is_some() {
                    ErrorCode::NotFound
                } else {
                    ErrorCode::Rejected
                },
                "workspace release is committed and non-cancellable",
            ));
        }
        if self
            .state
            .lifecycle
            .workspace_releases
            .remove(&token.sequence)
            .is_none()
        {
            return Err(BackendError::new(
                ErrorCode::NotFound,
                "no workspace release for this token",
            ));
        }
        let ids: Vec<_> = self.state.sessions.ids().cloned().collect();
        for id in ids {
            let _ = self.publish_session(&id);
        }
        Ok(CommandResult::Applied { revision: 0 })
    }

    pub(in crate::backend) fn commit_workspace_release(
        &mut self,
        token: PreparationToken,
    ) -> Result<CommandResult, BackendError> {
        self.validate_release_token(&token)?;
        Err(BackendError::new(
            ErrorCode::InvalidInput,
            "workspace commit requires its original admitted completion",
        ))
    }

    pub(in crate::backend) fn workspace_release_progress(
        &mut self,
        token: PreparationToken,
    ) -> Result<QueryResult, BackendError> {
        self.validate_release_token(&token)?;
        let preparation = self
            .state
            .lifecycle
            .workspace_releases
            .get(&token.sequence)
            .ok_or_else(|| {
                BackendError::new(ErrorCode::NotFound, "no workspace release for this token")
            })?;
        let mut progress = preparation.progress.clone();
        if !preparation.committed
            && let Err(error) = self.validate_workspace_capture(token.sequence)
        {
            progress.failures.push(error);
        }
        Ok(QueryResult::ReleaseProgress(progress))
    }
}
