//! Workspace release and captured registry authority payloads.
use std::collections::HashMap;

use octarium_domain::{
    session::identity::SessionId,
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId},
};

use crate::identity::{BackendId, PreparationToken, RuntimeLease, SessionKey};

#[derive(Clone, Debug)]
pub struct ReleasePreparation {
    pub token: PreparationToken,
    pub leases: Vec<RuntimeLease>,
    pub openings: Vec<PreparedOpening>,
    pub registry: CapturedRegistryAuthority,
}

/// Actual immutable registry observation. Missing rows are observed absence,
/// including genuine headless releases, rather than an authority bypass.
#[derive(Clone, Debug, PartialEq)]
pub struct CapturedRegistryAuthority {
    pub backend_id: BackendId,
    pub generation: String,
    pub revision: u64,
    pub session_epochs: HashMap<SessionId, u64>,
    pub projects: HashMap<ProjectId, ProjectMetadata>,
    pub workspaces: HashMap<WorkspaceId, WorkspaceDefinition>,
}

/// Immutable logical transition owned by this workspace preparation.
/// `None` is observed absence, never permission to accept an arbitrary epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedOpening {
    pub session: SessionKey,
    pub lease: Option<RuntimeLease>,
    pub before: Option<u64>,
    pub after: Option<u64>,
}
