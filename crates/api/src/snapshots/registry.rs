//! Registry and session-list observations.
use std::collections::{HashMap, HashSet};

use octarium_domain::{
    session::catalog::SessionSummary,
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId, WorkspaceNaming},
};

use crate::identity::SessionKey;

#[derive(Clone, Debug, Default)]
pub struct RegistrySnapshot {
    /// Present only for a versioned snapshot from the registry authority.
    pub version: Option<RegistryVersion>,
    pub host_name: Option<String>,
    pub projects: Vec<ProjectMetadata>,
    /// Archived projects retain their metadata, workspaces and sessions.
    pub archived_projects: HashSet<ProjectId>,
    pub workspaces: Vec<WorkspaceDefinition>,
    /// Naming fences captured atomically with the displayed workspace definitions.
    pub workspace_naming: HashMap<WorkspaceId, WorkspaceNaming>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryVersion {
    pub generation: String,
    pub revision: u64,
}

#[derive(Clone, Debug)]
pub struct SessionRecord {
    pub key: SessionKey,
    pub summary: SessionSummary,
}
