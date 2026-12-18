//! Workspace draft origin contract.

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftOrigin {
    pub workspace: Option<WorkspaceKey>,
    pub request: u64,
    pub registry: ServiceId,
    pub project: ProjectId,
}
