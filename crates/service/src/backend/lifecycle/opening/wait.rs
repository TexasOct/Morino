//! Opening wait phase: prompt/read guards, workspace readiness and interruption.
//!
//! A retained opening is gated here before any prompt, read or workspace transition observes it.

use octarium_api::{
    BackendError, ErrorCode,
    identity::{SessionKey, WorkspaceKey},
};

use super::{Pending, session_error};
use crate::backend::LocalBackendWorker;
use crate::domain::SessionId;
use crate::sessions::SettingsFailureKind;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    #[cfg(test)]
    pub(in crate::backend) fn test_with_opening_producers_held<R>(
        &mut self,
        callback: impl FnOnce(&mut Self) -> R,
    ) -> R {
        use std::sync::Arc;

        use octarium_sync::PoisonExt;

        let producers = Arc::clone(&self.state.sessions.opening.producers);
        let _guard = producers.lock_or_recover();
        callback(self)
    }

    #[cfg(test)]
    pub(in crate::backend) fn test_hold_next_saved_opening_registration(&mut self) {
        self.state.sessions.opening.hold_next_saved_registration = true;
    }

    pub(in crate::backend) fn prompt_opening_guard(&self, id: &SessionId) -> Option<(u64, u64)> {
        let opening = self.state.sessions.opening.sessions.get(id)?;
        Some((
            self.state.sessions.opening.open_epochs.get(id).copied()?,
            opening.catalog,
        ))
    }

    pub(in crate::backend) fn prompt_reads_ready(
        &self,
        key: &SessionKey,
    ) -> Result<bool, BackendError> {
        let opening = self
            .state
            .sessions
            .opening
            .sessions
            .get(&key.session)
            .ok_or_else(|| session_error(key, ErrorCode::NotOpen, "opening is not retained"))?;
        let session_discovery = self
            .state
            .services
            .runtime
            .session_profile(&key.session)
            .is_some_and(|profile| {
                profile.settings_discovery() == octarium_agent_protocol::SettingsDiscovery::Session
            });
        let settings = &self.state.sessions.sessions[&key.session].settings;
        if let Some(error) = &opening.history_error {
            return Err(error.clone());
        }
        if let Some(detail) = &settings.catalog_error {
            return Err(session_error(key, ErrorCode::ReadFailed, detail.clone()));
        }
        let catalog_waiting = settings.catalog_loading
            && !(session_discovery
                && self
                    .state
                    .services
                    .runtime
                    .generation(&key.session)
                    .is_some());
        if opening.history_loading || catalog_waiting {
            return Ok(false);
        }
        if let Some(failure) = &settings.failure
            && failure.kind == SettingsFailureKind::Read
        {
            return Err(session_error(
                key,
                ErrorCode::ReadFailed,
                failure.detail.clone(),
            ));
        }
        if !settings.catalog_loaded && !session_discovery {
            return Err(session_error(
                key,
                ErrorCode::ReadFailed,
                "Settings catalog is unavailable; Retry before submitting",
            ));
        }
        Ok(true)
    }

    pub(in crate::backend) fn runtime_intent_reads_ready(
        &self,
        key: &SessionKey,
    ) -> Result<bool, BackendError> {
        let opening = self
            .state
            .sessions
            .opening
            .sessions
            .get(&key.session)
            .ok_or_else(|| session_error(key, ErrorCode::NotOpen, "opening is not retained"))?;
        if let Some(error) = &opening.history_error {
            return Err(error.clone());
        }
        Ok(!opening.history_loading
            && !self.state.sessions.sessions[&key.session]
                .settings
                .catalog_loading)
    }

    pub(in crate::backend) fn opening_workspace_prepared(&self, workspace: &WorkspaceKey) -> bool {
        self.state
            .lifecycle
            .workspace_releases
            .values()
            .any(|preparation| preparation.workspace == *workspace)
    }

    pub(in crate::backend) fn ensure_opening_workspace(
        &self,
        workspace: &WorkspaceKey,
    ) -> Result<(), BackendError> {
        if self.opening_workspace_prepared(workspace) {
            let mut error = BackendError::new(ErrorCode::Busy, "Workspace release is prepared");
            error.resource = Some(Box::new(octarium_api::identity::ResourceKey::Workspace(
                workspace.clone(),
            )));
            return Err(error);
        }
        Ok(())
    }

    /// Admission of preparation permanently retires pre-transition workers,
    /// even when cancellation is admitted before the next pump.
    pub(in crate::backend) fn invalidate_workspace_opening(&mut self, workspace: &WorkspaceKey) {
        let detail = "Opening interrupted by workspace preparation; retry after cancellation";
        self.state.sessions.opening.discovery = self.state.sessions.opening.token();
        self.state.sessions.opening.open_epochs.clear();
        let ids: Vec<_> = self
            .state
            .sessions
            .opening
            .sessions
            .keys()
            .cloned()
            .collect();
        for id in ids {
            let incarnation = self.state.sessions.opening.token();
            let opening = self
                .state
                .sessions
                .opening
                .sessions
                .get_mut(&id)
                .expect("opening");
            opening.incarnation = incarnation;
            opening.transitioned = true;
            self.state
                .sessions
                .opening
                .open_epochs
                .insert(id.clone(), incarnation);
            let key = SessionKey {
                workspace: workspace.clone(),
                session: id.clone(),
            };
            let history_pending = opening.history_loading;
            opening.history_loading = false;
            if history_pending {
                opening.history_error = Some(session_error(&key, ErrorCode::ReadFailed, detail));
            }
            let resource = self
                .state
                .sessions
                .sessions
                .get_mut(&id)
                .expect("retained opening");
            if self.state.services.runtime.generation(&id).is_none()
                && (history_pending
                    || (resource.settings.catalog_loading
                        && resource.settings.context == opening.catalog_context))
            {
                resource.settings.catalog_error = Some(detail.to_owned());
                resource.settings.fail(SettingsFailureKind::Read, detail);
            }
            self.flush_catalog_diagnostics(&id);
            let _ = self.publish_session(&id);
        }
        for (_, pending) in std::mem::take(&mut self.state.sessions.opening.pending) {
            match pending {
                Pending::Open(key, _, completion) => self.complete_opening_command(
                    completion,
                    Err(session_error(&key, ErrorCode::Rejected, detail)),
                ),
                Pending::Catalog(key, Some(completion)) => self.complete_opening_command(
                    completion,
                    Err(session_error(&key, ErrorCode::Rejected, detail)),
                ),
                Pending::Catalog(_, None) => {}
                Pending::Project(completion) | Pending::WorkspaceSearch(completion) => self
                    .complete_opening_query(
                        completion,
                        Err(BackendError::new(ErrorCode::Rejected, detail)),
                    ),
                Pending::Discover(key, completion) => {
                    let mut error = BackendError::new(ErrorCode::Rejected, detail);
                    error.resource = Some(Box::new(
                        octarium_api::identity::ResourceKey::Workspace(key),
                    ));
                    self.complete_opening_query(completion, Err(error));
                }
            }
        }
        for (key, _, _, completion) in
            std::mem::take(&mut self.state.sessions.opening.history_queries)
        {
            self.complete_opening_query(
                completion,
                Err(session_error(&key, ErrorCode::Rejected, detail)),
            );
        }
    }

    #[cfg(test)]
    pub(in crate::backend) fn has_opening_work(&self) -> bool {
        !self.state.sessions.opening.pending.is_empty()
            || self
                .state
                .sessions
                .opening
                .sessions
                .values()
                .any(|opening| opening.history_loading)
    }
}
