//! Registry authority and captured removal, independent of a selected workspace.
use octarium_api as api;
pub const OPERATION_WORKSPACE_ARCHIVES: &str = "registry.workspace_archives";
pub const OPERATION_SET_WORKSPACE_ARCHIVED: &str = "registry.set_workspace_archived";
pub const OPERATION_SET_PROJECT_ARCHIVED: &str = "registry.set_project_archived";
pub const OPERATION_SET_HOST_NAME: &str = "registry.set_host_name";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSetHostName {
    pub schema: u32,
    pub service: super::ids::WireServiceId,
    pub version: super::catalog::WireRegistryVersion,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSetProjectArchived {
    pub schema: u32,
    pub service: super::ids::WireServiceId,
    pub project: super::ids::WirePath,
    pub version: super::catalog::WireRegistryVersion,
    pub archived: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceArchives {
    pub schema: u32,
    pub version: super::catalog::WireRegistryVersion,
    pub workspaces: Vec<super::catalog::WireWorkspaceDefinition>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireSetWorkspaceArchived {
    pub schema: u32,
    pub service: super::ids::WireServiceId,
    pub workspace: super::ids::WireWorkspaceKey,
    pub version: super::catalog::WireRegistryVersion,
    pub archived: bool,
}

use serde::{Deserialize, Serialize};

use crate::{
    catalog::{WireProjectMetadata, WireWorkspaceDefinition},
    error::WireBackendError,
    ids::WireBackendId,
    session::WireReleasePreparation,
};
pub const OPERATION_REMOVE_PROJECT: &str = "registry.remove_project";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireRemoveProject {
    pub schema: u32,
    pub service: crate::ids::WireServiceId,
    pub project: crate::ids::WirePath,
    pub version: crate::catalog::WireRegistryVersion,
}

pub const OPERATION_REGISTRY_AUTHORITY: &str = "registry.authority";
pub const OPERATION_PROJECT_VALIDATE: &str = "project.validate";
/// Side-effect-free folder validation; filesystem authority stays in daemon.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireProjectValidation {
    pub schema: u32,
    pub path: crate::ids::WirePath,
}
pub const OPERATION_REGISTRY_REMOVE: &str = "registry.remove_captured";
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireRegistryRemoval {
    pub schema: u32,
    pub authority: WireCapturedRegistryAuthority,
    pub workspaces: Vec<String>,
    pub project: Option<String>,
    /// Backend-issued preparations whose commits and physical progress the
    /// daemon independently verifies. Ordered exactly as `workspaces`.
    pub releases: Vec<WireReleasePreparation>,
    /// The initiating client flushed its captured reference removals before
    /// requesting durable backend deletion. This is an ordering assertion, not
    /// permission to bypass the daemon's registry or runtime fences.
    pub client_state_flushed: bool,
    /// Remaining caller deadline, not a process-local clock value.
    pub timeout_ms: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WireRegistryRemovalReceipt {
    pub schema: u32,
    pub backend: WireBackendId,
    pub generation: String,
    pub original_revision: u64,
    pub revision: u64,
    pub removed: Vec<WireWorkspaceDefinition>,
    pub project: Option<WireProjectMetadata>,
}

// ---------------------------------------------------------------------------
// Captured registry authority: the snapshot a removal must present verbatim.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireCapturedRegistryAuthority {
    pub backend_id: crate::ids::WireBackendId,
    pub generation: String,
    pub revision: u64,
    pub session_epochs: std::collections::HashMap<String, u64>,
    pub projects: std::collections::HashMap<String, crate::catalog::WireProjectMetadata>,
    pub workspaces: std::collections::HashMap<String, crate::catalog::WireWorkspaceDefinition>,
}

impl From<&api::commands::CapturedRegistryAuthority> for WireCapturedRegistryAuthority {
    fn from(value: &api::commands::CapturedRegistryAuthority) -> Self {
        Self {
            backend_id: crate::ids::WireBackendId::from_api(&value.backend_id),
            generation: value.generation.clone(),
            revision: value.revision,
            session_epochs: value
                .session_epochs
                .iter()
                .map(|(session, epoch)| (session.0.clone(), *epoch))
                .collect(),
            projects: value
                .projects
                .iter()
                .map(|(id, metadata)| (id.as_str().to_owned(), metadata.into()))
                .collect(),
            workspaces: value
                .workspaces
                .iter()
                .map(|(id, definition)| (id.as_str().to_owned(), definition.into()))
                .collect(),
        }
    }
}

impl WireCapturedRegistryAuthority {
    pub fn to_api(&self) -> Result<api::commands::CapturedRegistryAuthority, WireBackendError> {
        Ok(api::commands::CapturedRegistryAuthority {
            backend_id: self.backend_id.to_api()?,
            generation: self.generation.clone(),
            revision: self.revision,
            session_epochs: self
                .session_epochs
                .iter()
                .map(|(session, epoch)| (octarium_domain::SessionId::new(session.clone()), *epoch))
                .collect(),
            projects: self
                .projects
                .iter()
                .map(|(id, metadata)| {
                    let id = octarium_domain::workspace::ProjectId::from_persisted_path(
                        std::path::Path::new(id),
                    )
                    .map_err(|error| {
                        WireBackendError::invalid(format!("project id is not canonical: {error}"))
                    })?;
                    Ok((id, metadata.to_api()?))
                })
                .collect::<Result<_, WireBackendError>>()?,
            workspaces: self
                .workspaces
                .iter()
                .map(|(id, definition)| {
                    let id = octarium_domain::workspace::WorkspaceId::parse(id.clone()).map_err(
                        |error| {
                            WireBackendError::invalid(format!("workspace id is invalid: {error}"))
                        },
                    )?;
                    Ok((id, definition.to_api()?))
                })
                .collect::<Result<_, WireBackendError>>()?,
        })
    }
}
