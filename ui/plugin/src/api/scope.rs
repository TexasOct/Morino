//! Workspace identity and attachment data passed to runtime plugins.

use std::{
    any::Any,
    path::{Path, PathBuf},
    sync::Arc,
};

use octarium_api::{BackendError, ServiceId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;
use octarium_ui_ipc::request::{RequestError, Requests};
use octarium_ui_store::ClientStore;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetachReason {
    Navigate,
    Reconnect,
    LinkLost,
    Released,
    Reset,
    Shutdown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceLocation {
    pub key: WorkspaceKey,
    pub project_id: ProjectId,
    pub root: PathBuf,
    pub local: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkspaceCatalog {
    pub connected: bool,
    pub workspaces: Vec<WorkspaceLocation>,
}

pub struct ScopeAttachment<'a> {
    pub request: u64,
    pub incarnation: u64,
    pub service: &'a ServiceId,
    pub daemon_service: &'a ServiceId,
    pub workspace: &'a WorkspaceKey,
    pub root: &'a Path,
    pub requests: &'a Arc<Requests>,
    pub owner: &'a Arc<dyn Any + Send + Sync>,
    pub store: Option<&'a ClientStore>,
    pub reconnecting: bool,
    /// Kind-owned restore payload; the owning runtime downcasts its own type.
    pub hints: &'a dyn Any,
    pub map_request_error: fn(RequestError) -> BackendError,
}

pub struct PrewarmTarget<'a> {
    pub service: &'a ServiceId,
    pub workspace: &'a WorkspaceKey,
    pub root: &'a Path,
    pub requests: &'a Arc<Requests>,
    pub owner: &'a Arc<dyn Any + Send + Sync>,
    pub store: Option<&'a ClientStore>,
}
