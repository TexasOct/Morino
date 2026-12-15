//! Session discovery, history and settings queries.
//!
//! Queries never fabricate a result: a retained history error, a superseded cursor and a missing
//! runtime each map onto their typed API refusal.

use octarium_api::{
    BackendError, ErrorCode,
    identity::{SessionKey, WorkspaceKey},
    queries::QueryResult,
    snapshots::SessionRecord,
};

use crate::backend::LocalBackendWorker;
use octarium_agent_protocol::AgentRuntimeHost as RuntimeAdapter;

impl<A: RuntimeAdapter + 'static> LocalBackendWorker<A> {
    // ---- Queries ----------------------------------------------------------

    pub(in crate::backend) fn discover_sessions(
        &mut self,
        workspace: WorkspaceKey,
    ) -> Result<QueryResult, BackendError> {
        self.validate_workspace(&workspace)?;
        let records = self
            .state
            .services
            .catalog
            .active_order
            .iter()
            .filter_map(|id| self.state.services.catalog.sessions.get(id))
            .map(|summary| SessionRecord {
                key: SessionKey {
                    workspace: workspace.clone(),
                    session: summary.id.clone(),
                },
                summary: summary.clone(),
            })
            .collect();
        Ok(QueryResult::Sessions(records))
    }

    pub(in crate::backend) fn session_history(
        &mut self,
        session: SessionKey,
        since: Option<String>,
    ) -> Result<QueryResult, BackendError> {
        self.validate_session(&session)?;
        let resource = self
            .state
            .sessions
            .sessions
            .get(&session.session)
            .ok_or_else(|| BackendError::new(ErrorCode::NotOpen, "session is not open"))?;
        if let Some(error) = self
            .state
            .sessions
            .opening
            .sessions
            .get(&session.session)
            .filter(|opening| {
                resource.transcript_revision().sources == opening.source_revision
                    && self
                        .state
                        .services
                        .runtime
                        .generation(&session.session)
                        .is_none()
            })
            .and_then(|opening| opening.history_error.as_ref())
        {
            return Err(error.clone());
        }
        let catalog = self
            .state
            .services
            .runtime
            .session_catalog(&session.session)
            .map_err(|error| {
                crate::backend::lifecycle::session_error(
                    &session,
                    ErrorCode::Unsupported,
                    error.to_string(),
                )
            })?;
        let conversation = resource.conversation();
        if catalog.requires_runtime_history(&session.session)
            && self
                .state
                .services
                .runtime
                .generation(&session.session)
                .is_none()
            && conversation.history_entries.is_empty()
        {
            return Err(crate::backend::lifecycle::session_error(
                &session,
                ErrorCode::NotRunning,
                "History requires an attached runtime",
            ));
        }
        let start = match since {
            None => 0,
            Some(cursor) => conversation
                .history_entries
                .iter()
                .position(|entry| entry.id.as_deref() == Some(&cursor))
                .map(|index| index + 1)
                .ok_or_else(|| {
                    crate::backend::lifecycle::session_error(
                        &session,
                        ErrorCode::Rejected,
                        "History cursor is unavailable; request full history",
                    )
                })?,
        };
        let mut batch = catalog
            .retained_history(
                &conversation.history_entries[start..],
                conversation.leaf_id.clone(),
            )
            .map_err(|error| {
                crate::backend::lifecycle::session_error(
                    &session,
                    ErrorCode::ReadFailed,
                    error.to_string(),
                )
            })?;
        batch.usage = conversation.usage.clone();
        Ok(QueryResult::History(batch))
    }

    pub(in crate::backend) fn session_settings(
        &mut self,
        session: SessionKey,
    ) -> Result<QueryResult, BackendError> {
        self.validate_session(&session)?;
        let resource = self
            .state
            .sessions
            .sessions
            .get(&session.session)
            .ok_or_else(|| BackendError::new(ErrorCode::NotOpen, "session is not open"))?;
        let mut settings = crate::backend::snapshot::settings_snapshot(
            resource,
            &session,
            &self.inner.identity.service,
        );
        self.decorate_agent_settings(&session.session, &mut settings);
        Ok(QueryResult::Settings(Box::new(settings)))
    }
}
