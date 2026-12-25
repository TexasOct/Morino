//! Workspace draft origin and branch contracts.

use morino_api::{ServiceId, WorkspaceKey};
use morino_domain::workspace::ProjectId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftOrigin {
    pub workspace: Option<WorkspaceKey>,
    pub request: u64,
    pub registry: ServiceId,
    pub project: ProjectId,
    pub isolated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftBranch {
    pub name: String,
    pub oid: String,
    pub current: bool,
}
