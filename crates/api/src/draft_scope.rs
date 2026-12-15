//! Shared identity validation for client-owned file and session draft storage.

use crate::identity::{BackendId, FileKey, SessionKey, WorkspaceKey};
use octarium_domain::{session::identity::SessionId, workspace::WorkspaceId};

/// A draft adapter accepts only keys in its captured backend, workspace, and
/// (when bound to file drafts) owning session.
#[derive(Clone, Debug)]
pub struct DraftScope {
    backend: BackendId,
    workspace: WorkspaceId,
    session: Option<SessionId>,
}

impl DraftScope {
    pub fn new(backend: BackendId, workspace: WorkspaceId) -> Self {
        Self {
            backend,
            workspace,
            session: None,
        }
    }

    pub fn for_session(backend: BackendId, workspace: WorkspaceId, session: SessionId) -> Self {
        Self {
            backend,
            workspace,
            session: Some(session),
        }
    }

    pub fn with_session(&self, session: SessionId) -> Self {
        Self {
            backend: self.backend.clone(),
            workspace: self.workspace.clone(),
            session: Some(session),
        }
    }

    pub fn backend(&self) -> &BackendId {
        &self.backend
    }

    pub fn workspace(&self) -> &WorkspaceId {
        &self.workspace
    }

    pub fn session(&self) -> Option<&SessionId> {
        self.session.as_ref()
    }

    pub fn validate_workspace_key(&self, key: &WorkspaceKey) -> Result<(), DraftAdapterError> {
        if key.backend != self.backend {
            return Err(DraftAdapterError::WrongBackend);
        }
        if key.workspace != self.workspace {
            return Err(DraftAdapterError::WrongWorkspace);
        }
        Ok(())
    }

    pub fn validate_session_key(&self, key: &SessionKey) -> Result<(), DraftAdapterError> {
        self.validate_workspace_key(&key.workspace)
    }

    pub fn validate_file_key(&self, key: &FileKey) -> Result<(), DraftAdapterError> {
        self.validate_workspace_key(&key.workspace)
    }
}

use octarium_domain::files::DraftAdapterError;
