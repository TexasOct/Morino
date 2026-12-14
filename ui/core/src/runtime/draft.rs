//! Pre-workspace draft selection and host capability value contracts.

use octarium_api::{BackendId, ServiceId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftOrigin {
    pub workspace: Option<WorkspaceKey>,
    pub request: u64,
    pub registry: ServiceId,
    pub project: ProjectId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistrationHost {
    pub request: u64,
    pub registry: ServiceId,
    pub local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftHost {
    pub registration: Option<RegistrationHost>,
    pub label: String,
    pub registry: ServiceId,
    pub projects: Vec<(String, DraftOrigin)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftBranch {
    pub name: String,
    pub oid: String,
    pub current: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftHostChoice {
    pub key: String,
    pub label: String,
    pub description: Option<String>,
    pub backend: Option<BackendId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftWorkspaceCreation {
    pub origin: DraftOrigin,
    pub title: String,
    pub worktree_base: Option<String>,
}
