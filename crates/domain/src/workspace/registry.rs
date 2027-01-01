use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::identity::{ProjectId, WorkspaceId};
use crate::session::identity::SessionId;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectMetadata {
    pub id: ProjectId,
    pub display_name: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceDefinition {
    pub id: WorkspaceId,
    pub project_id: ProjectId,
    /// Daemon-managed checkout, independent of the owning project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<PathBuf>,
    pub name: String,
    pub session_ids: Vec<SessionId>,
}

/// The origin of a workspace's presentation name, never its identity.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspaceNameProvenance {
    Placeholder,
    FirstUserText,
    FirstSessionName,
    User,
}

/// A separate revision fences naming without rejecting unrelated membership writes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceNaming {
    pub provenance: WorkspaceNameProvenance,
    pub revision: u64,
    pub auto_name_settled: bool,
}

impl WorkspaceNaming {
    pub fn user() -> Self {
        Self {
            provenance: WorkspaceNameProvenance::User,
            revision: 0,
            auto_name_settled: true,
        }
    }
}

impl WorkspaceDefinition {
    pub fn root(&self) -> &Path {
        self.checkout
            .as_deref()
            .unwrap_or_else(|| self.project_id.as_path())
    }

    /// Session ownership is a registry value, independent of open tabs.
    pub fn owns_session(&self, id: &SessionId) -> bool {
        self.session_ids.contains(id)
    }
}
