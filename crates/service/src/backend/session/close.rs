//! Session close preparation, commit and removal.
//!
//! Close is staged: prepare captures the exact generation, commit revalidates it and is the only
//! step that closes the runtime and drops the retained session.

use std::time::Instant;

use morino_agent_protocol::AgentRuntimeHost;
use morino_api::{
    BackendError, ErrorCode,
    commands::CommandResult,
    events::BackendEvent,
    identity::{PreparationToken, RuntimeLease, SessionKey},
};
use morino_domain::SessionId;

use crate::{
    OUTCOME_CAPACITY,
    backend::{LocalBackendWorker, lifecycle::SessionCapture, state::SessionClosePreparation},
};

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    pub(in crate::backend) fn prepare_session_close_at(
        &mut self,
        session: SessionKey,
        incarnation: u64,
        lease: Option<RuntimeLease>,
    ) -> Result<CommandResult, BackendError> {
        self.validate_observed_close(&session, incarnation, &lease)?;
        self.prepare_session_close(session)
    }

    pub(in crate::backend) fn validate_observed_close(
        &self,
        session: &SessionKey,
        incarnation: u64,
        lease: &Option<RuntimeLease>,
    ) -> Result<(), BackendError> {
        self.validate_session(session)?;
        if incarnation == 0
            || self
                .state
                .sessions
                .opening
                .open_epochs
                .get(&session.session)
                != Some(&incarnation)
        {
            return Err(crate::backend::lifecycle::session_error(
                session,
                ErrorCode::StaleRevision,
                "observed Session opening changed",
            ));
        }
        if let Some(lease) = lease {
            self.service_id().validate_service(&lease.service)?;
            if &lease.session != session || lease.generation == 0 {
                return Err(crate::backend::lifecycle::session_error(
                    session,
                    ErrorCode::StaleGeneration,
                    "observed close lease changed",
                ));
            }
        }
        if self.state.services.runtime.generation(&session.session)
            != lease.as_ref().map(|lease| lease.generation)
        {
            return Err(crate::backend::lifecycle::session_error(
                session,
                ErrorCode::StaleGeneration,
                "observed Session runtime changed",
            ));
        }
        Ok(())
    }

    pub(in crate::backend) fn prepare_session_close(
        &mut self,
        session: SessionKey,
    ) -> Result<CommandResult, BackendError> {
        self.abandon_session_closes();
        self.validate_session(&session)?;
        if !self.is_open(&session.session) {
            return Err(BackendError::new(ErrorCode::NotOpen, "session is not open"));
        }
        self.ensure_preparation_capacity()?;
        // Runtime acquisition must succeed before retiring accepted prompt work.
        let generation = self.state.services.runtime.generation(&session.session);
        let capture = self.capture_release_session(&session)?;
        self.apply_session_close_draft(session, generation, capture)
    }

    pub(in crate::backend) fn apply_session_close_draft(
        &mut self,
        session: SessionKey,
        generation: Option<u64>,
        capture: SessionCapture,
    ) -> Result<CommandResult, BackendError> {
        self.ensure_preparation_capacity()?;
        self.state
            .services
            .runtime
            .cancel_recovery(&session.session);
        self.state
            .services
            .runtime
            .withdraw_reserved_prompt(&session.session);
        self.reject_prompt(
            &session.session,
            ErrorCode::Rejected,
            "session close is prepared",
        );
        self.cancel_session_naming(&session.session);
        let capture = self.refresh_preparation_capture(capture)?;
        let token = self.allocate_preparation();
        self.state.lifecycle.session_closes.insert(
            token.sequence,
            SessionClosePreparation {
                session: session.clone(),
                generation,
                capture,
                token: token.clone(),
                owner: None,
                created_at: Instant::now(),
            },
        );
        let lease = generation.map(|generation| RuntimeLease {
            service: self.service_id(),
            session: session.clone(),
            generation,
        });
        self.state
            .interaction
            .editor_text
            .invalidate(&session.session);
        if let Err(error) = self.publish_session(&session.session) {
            self.state.lifecycle.session_closes.remove(&token.sequence);
            return Err(error);
        }
        Ok(CommandResult::SessionClosePrepared {
            token,
            session,
            lease,
        })
    }

    pub(in crate::backend) fn cancel_session_close(
        &mut self,
        token: PreparationToken,
    ) -> Result<CommandResult, BackendError> {
        let preparation = self.take_session_close(&token)?;
        // Prepare did not touch the resource, so cancellation restores the open
        // phase exactly; the runtime and drafts were never released.
        if let Some(resource) = self.state.sessions.get_mut(&preparation.session.session) {
            resource.cancel_close();
        }
        // Cancellation is already applied; a closed observation channel cannot
        // change its authoritative completion into a refusal.
        let _ = self.publish_session(&preparation.session.session);
        Ok(CommandResult::Applied { revision: 0 })
    }

    pub(in crate::backend) fn commit_session_close(
        &mut self,
        token: PreparationToken,
    ) -> Result<CommandResult, BackendError> {
        self.validate_release_token(&token)?;
        let preparation = self
            .state
            .lifecycle
            .session_closes
            .get(&token.sequence)
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::NotFound,
                    "no session-close preparation for this token",
                )
            })?;
        self.validate_release_capture(&preparation.capture)?;
        if preparation.generation.is_some() {
            return Err(BackendError::new(
                ErrorCode::InvalidInput,
                "attached close requires its original admitted completion",
            ));
        }
        let preparation = self.take_session_close(&token)?;
        let id = preparation.session.session.clone();
        // Revalidate the captured generation before acting. A generation that
        // exited or was replaced between prepare and commit cannot be released
        // by this stale token.
        let current = self.state.services.runtime.generation(&id);
        if current != preparation.generation {
            return Err(BackendError::new(
                ErrorCode::StaleGeneration,
                "session generation changed before commit",
            ));
        }
        self.state.services.runtime.close_session(&id, None);
        self.close_and_remove_session(&id)?;
        Ok(CommandResult::Applied { revision: 0 })
    }

    fn take_session_close(
        &mut self,
        token: &PreparationToken,
    ) -> Result<SessionClosePreparation, BackendError> {
        self.validate_release_token(token)?;
        let preparation = self
            .state
            .lifecycle
            .session_closes
            .remove(&token.sequence)
            .ok_or_else(|| {
                BackendError::new(
                    ErrorCode::NotFound,
                    "no session-close preparation for this token",
                )
            })?;
        Ok(preparation)
    }

    pub(in crate::backend) fn preparation_capacity_ready(&self) -> Result<(), BackendError> {
        let reusable = self
            .state
            .lifecycle
            .workspace_releases
            .values()
            .filter(|p| p.terminal.as_ref().is_some_and(Result::is_ok))
            .count();
        if self.state.lifecycle.session_closes.len() + self.state.lifecycle.workspace_releases.len()
            - reusable
            >= OUTCOME_CAPACITY
        {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "preparation ownership capacity reached",
            ));
        }
        Ok(())
    }

    pub(in crate::backend) fn ensure_preparation_capacity(&mut self) -> Result<(), BackendError> {
        while self.state.lifecycle.session_closes.len()
            + self.state.lifecycle.workspace_releases.len()
            >= OUTCOME_CAPACITY
        {
            let terminal = self
                .state
                .lifecycle
                .workspace_releases
                .iter()
                .find(|(_, preparation)| preparation.terminal.as_ref().is_some_and(Result::is_ok))
                .map(|(sequence, _)| *sequence);
            let Some(sequence) = terminal else {
                return Err(BackendError::new(
                    ErrorCode::Busy,
                    "preparation ownership capacity reached",
                ));
            };
            self.state.lifecycle.workspace_releases.remove(&sequence);
        }
        Ok(())
    }

    pub(in crate::backend) fn allocate_preparation(&mut self) -> PreparationToken {
        let sequence = self.state.lifecycle.allocate_token();
        PreparationToken {
            service: self.service_id(),
            sequence,
            revision: sequence,
        }
    }

    pub(in crate::backend) fn remove_session(
        &mut self,
        id: &SessionId,
    ) -> Result<(), BackendError> {
        self.remove_session_with_policy(id, false)
    }

    pub(in crate::backend) fn close_and_remove_session(
        &mut self,
        id: &SessionId,
    ) -> Result<(), BackendError> {
        self.remove_session_with_policy(id, true)
    }

    fn remove_session_with_policy(
        &mut self,
        id: &SessionId,
        persist_close: bool,
    ) -> Result<(), BackendError> {
        if self.state.queue.queue_reconciliation.retains_session(id) {
            return Err(BackendError::new(
                ErrorCode::Busy,
                "queue reconciliation or recovery handoff remains owned",
            ));
        }
        if persist_close {
            self.state
                .services
                .registry
                .mark_session_closed(&self.state.services.workspace.workspace, id)?;
        }
        self.reject_prompt(id, ErrorCode::NotOpen, "session closed");
        self.cancel_session_naming(id);
        self.schedule_durable_history_save_including_pending(id);
        self.state.history.durable_fingerprints.remove(id);
        self.state.history.live_coalescer.remove(id);
        self.state.history.deferred_history_reads.remove(id);
        self.state.history.history_refresh.remove(id);
        self.state.history.history_recovery.remove(id);
        self.state.history.accepted_history_reads.remove(id);
        self.state.sessions.opening.sessions.remove(id);
        self.state.sessions.opening.open_epochs.remove(id);
        self.state.interaction.extensions.pending.remove(id);
        self.state.interaction.editor_text.invalidate(id);
        self.state.sessions.remove(id);
        self.state.services.reading.residents.remove(id);
        self.state.services.catalog.sessions.remove(id);
        self.state
            .services
            .catalog
            .active_order
            .retain(|candidate| candidate != id);
        // Normal catalog removal is not a failure or a stream-loss barrier.
        // Preserve queued terminal acknowledgments and handle dormant rows too.
        let key = SessionKey {
            workspace: self.state.services.workspace.clone(),
            session: id.clone(),
        };
        self.inner.summaries.withdraw(&key)?;
        self.inner.hub.publish(|snapshot| {
            snapshot.detail_sources.remove(&key);
            snapshot.sessions.retain(|session| session.key != key);
            BackendEvent::SessionRemoved(key)
        })?;
        self.resolve_session_notifications(
            id,
            morino_domain::notification::NotificationResolution::SessionReleased,
        );
        Ok(())
    }
}
