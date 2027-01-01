//! Session-scoped command and query dispatch for the local service.
//!
//! Every arm here performs real work over the composed services: the B1-E
//! [`RuntimeService`] owns process scheduling, reservations, receipts and exact
//! generation stops; the backend-owned [`SessionResource`] owns the retained
//! conversation, settings and close phase; the durable adapters own files and
//! the registry. This module translates the frozen `morino_api` command/query
//! vocabulary into those operations and projects the results back. It never
//! fabricates success for an operation it cannot perform.
//!
//! Contract boundaries preserved:
//!
//! - a dormant `OpenSession`/`CreateSession` reads history and catalogs without starting Pi; a
//!   first prompt captures the selected argv;
//! - accepted-command receipts and deferred prompts come from the runtime service's own host, so
//!   dropping an observation never replays a command;
//! - close and release are staged: prepare captures exact generations, commit is the only step that
//!   acts, and a capture that no longer matches is a typed stale refusal;
//! - every emitted `BackendEvent` is published under the hub's revision barrier with stable
//!   resource identity.

use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use morino_agent_protocol::AgentRuntimeHost;
use morino_api::{
    BackendError, ErrorCode, ServiceId,
    commands::{CommandResult, ExtensionAnswer, PromptMode},
    identity::{ExtensionRequestVersion, ResourceKey, RuntimeLease, SessionKey, WorkspaceKey},
};
use morino_domain::session::presentation::ComposerMode;
use morino_sessions::service::ExecutionFeedback;

use crate::backend::LocalBackendWorker;

mod admission;
mod close;
mod draft_agent;
mod interaction;
mod notifications;
mod permissions;
mod projection;
mod prompt;
mod queries;
pub(in crate::backend) mod reading;
mod rename;
pub(in crate::backend) mod settings;
mod settings_commands;
mod workspace_release;

pub(in crate::backend) use interaction::{EditorTextState, ExtensionState, PendingCompact};
pub(in crate::backend) use notifications::PublishedSessionNotifications;
pub(in crate::backend) use permissions::{PendingDecision, withdrawn};
pub(in crate::backend) use prompt::{
    NamingInbox, NamingSender, PendingPrompt, PendingRuntimeIntent, PendingSessionNaming,
    naming_channel,
};
pub use prompt::{
    SessionNamingReply, SessionNamingRequest, SessionNamingService, SessionTitleObserver,
};
pub(in crate::backend) use rename::PendingRename;

#[derive(Clone, Copy)]
enum AgentAdmission {
    Bind,
    BindAndSelectProject,
    /// Existing reserved membership; never bind/create or adopt a saved source.
    Fresh(u64),
}

/// Maps an execution refusal onto the API error vocabulary. Refusals are typed
/// and carry no fabricated receipt.
pub(super) fn feedback_error(session: &SessionKey, feedback: ExecutionFeedback) -> BackendError {
    let (code, detail) = match feedback {
        ExecutionFeedback::Rejected(detail) => (ErrorCode::Rejected, detail),
        other => {
            let code = match other {
                ExecutionFeedback::NotOpen => ErrorCode::NotOpen,
                ExecutionFeedback::Starting => ErrorCode::Starting,
                ExecutionFeedback::Stopping => ErrorCode::Stopping,
                ExecutionFeedback::Busy => ErrorCode::Busy,
                ExecutionFeedback::Backpressure => ErrorCode::Backpressure,
                ExecutionFeedback::Disconnected => ErrorCode::NotRunning,
                ExecutionFeedback::StartFailed(_) => ErrorCode::WorkerFailed,
                ExecutionFeedback::Unsupported { .. } => ErrorCode::Unsupported,
                ExecutionFeedback::Rejected(_) => unreachable!(),
            };
            (code, format!("{other:?}"))
        }
    };
    let mut error = BackendError::new(code, detail);
    error.resource = Some(Box::new(ResourceKey::Session(session.clone())));
    error
}

/// The composer delivery mode for one prompt mode.
pub(super) fn composer_for(mode: PromptMode) -> (bool, ComposerMode) {
    match mode {
        PromptMode::Prompt => (false, ComposerMode::Steer),
        PromptMode::Steer => (true, ComposerMode::Steer),
        PromptMode::FollowUp => (true, ComposerMode::FollowUp),
    }
}

fn now_epoch_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

impl<A: AgentRuntimeHost + 'static> LocalBackendWorker<A> {
    /// Service identity this worker is scoped to, for building receipts.
    fn service_id(&self) -> ServiceId {
        self.inner.identity.service.clone()
    }

    /// Rejects a session reference that is not scoped to this backend's
    /// workspace before any service call or resource mutation.
    pub(super) fn validate_session(&self, key: &SessionKey) -> Result<(), BackendError> {
        self.inner
            .identity
            .service
            .validate_workspace(&key.workspace)?;
        if key.workspace != self.state.services.workspace {
            return Err(BackendError::new(
                ErrorCode::WrongBackend,
                "session belongs to another workspace scope",
            ));
        }
        Ok(())
    }

    /// Resolves the workspace root captured for a workspace from the durable
    /// registry. It never falls back to the process working directory.
    pub(super) fn workspace_root(&self, key: &WorkspaceKey) -> Result<PathBuf, BackendError> {
        let (definition, project) = self
            .state
            .services
            .registry
            .registered(&key.workspace)
            .ok_or_else(|| BackendError::new(ErrorCode::NotFound, "workspace is not registered"))?;
        debug_assert_eq!(definition.project_id, project.id);
        Ok(definition.root().to_path_buf())
    }

    pub(super) fn set_session_title(
        &mut self,
        session: SessionKey,
        name: Option<String>,
    ) -> Result<CommandResult, BackendError> {
        self.validate_session(&session)?;
        if !self.state.sessions.sessions.contains_key(&session.session) {
            return Err(BackendError::new(ErrorCode::NotOpen, "session is not open"));
        }
        self.cancel_session_naming(&session.session);
        let title = name.as_deref().map(|title| title.trim().to_owned());
        let result = self
            .state
            .services
            .registry
            .set_session_title(&session.session, name)?;
        let resource = self
            .state
            .sessions
            .sessions
            .get_mut(&session.session)
            .expect("validated retained session");
        resource.set_user_title(title.clone());
        let summary = resource.summary().clone();
        if let Some(existing) = self
            .state
            .services
            .catalog
            .sessions
            .get_mut(&session.session)
        {
            *existing = summary;
        }
        self.publish_session(&session.session)?;
        if let Some(observer) = &self.state.services.session_title_observer {
            observer(&session, title.as_deref().unwrap_or(""));
        }
        Ok(result)
    }

    pub(super) fn clear_queue(
        &mut self,
        lease: RuntimeLease,
    ) -> Result<CommandResult, BackendError> {
        self.validate_lease(&lease)?;
        Err(BackendError::new(
            ErrorCode::InvalidInput,
            "queue control requires its original admitted completion",
        ))
    }

    pub(super) fn stop_work(&mut self, lease: RuntimeLease) -> Result<CommandResult, BackendError> {
        self.validate_lease(&lease)?;
        Err(BackendError::new(
            ErrorCode::InvalidInput,
            "queue control requires its original admitted completion",
        ))
    }

    pub(super) fn release_session(
        &mut self,
        lease: RuntimeLease,
    ) -> Result<CommandResult, BackendError> {
        self.validate_lease(&lease)?;
        Err(BackendError::new(
            ErrorCode::InvalidInput,
            "release requires its original admitted completion",
        ))
    }

    pub(super) fn respond_to_extension(
        &mut self,
        lease: RuntimeLease,
        request: String,
        version: ExtensionRequestVersion,
        answer: ExtensionAnswer,
    ) -> Result<CommandResult, BackendError> {
        let key = lease.session.clone();
        self.answer_extension(lease, request, version, answer)
            .map_err(|mut error| {
                error.resource = Some(Box::new(ResourceKey::Session(key)));
                error
            })
    }

    pub(super) fn archive_session(
        &mut self,
        session: SessionKey,
        archived_at: u64,
    ) -> Result<CommandResult, BackendError> {
        self.validate_session(&session)?;
        // Archive is refused while work is live so a running session is not
        // hidden from its owner.
        if let Some(resource) = self.state.sessions.get(&session.session)
            && resource.has_active_work()
        {
            return Err(BackendError::new(
                ErrorCode::Rejected,
                "session has active work",
            ));
        }
        let archived_at = if archived_at == 0 {
            now_epoch_seconds()
        } else {
            archived_at
        };
        self.cancel_session_naming(&session.session);
        self.state
            .services
            .catalog
            .archive(&session.session, archived_at)
            .map_err(|message| BackendError::new(ErrorCode::Rejected, message))?;
        Ok(CommandResult::Applied { revision: 0 })
    }

    pub(super) fn restore_session(
        &mut self,
        session: SessionKey,
    ) -> Result<CommandResult, BackendError> {
        self.validate_session(&session)?;
        if !self.state.services.catalog.restore(&session.session) {
            return Err(BackendError::new(
                ErrorCode::NotFound,
                "session is not archived",
            ));
        }
        Ok(CommandResult::Applied { revision: 0 })
    }

    // ---- Workspace release ------------------------------------------------

    pub(super) fn flush_persistence(&mut self) -> Result<CommandResult, BackendError> {
        // The backend registry owner is durable per mutation; this explicit
        // flush re-syncs it and reports its revision. Client-owned persistence
        // (drafts/preferences) is composed by the desktop adapter in B2-L2; the
        // backend never fabricates a client flush it does not own.
        let revision = self.state.services.registry.flush()?;
        Ok(CommandResult::PersistenceFlushed { revision })
    }

    // ---- Lease helpers ----------------------------------------------------

    pub(super) fn validate_lease(&self, lease: &RuntimeLease) -> Result<(), BackendError> {
        self.inner
            .identity
            .service
            .validate_service(&lease.service)?;
        self.validate_session(&lease.session)?;
        let current = self
            .state
            .services
            .runtime
            .lease(&lease.session.session)
            .ok_or_else(|| BackendError::new(ErrorCode::NotRunning, "no generation is attached"))?;
        lease.validate_current(&current)
    }
}
