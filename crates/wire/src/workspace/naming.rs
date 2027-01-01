//! Backend-owned naming fences; never inferred by a client from a title.

use morino_domain::workspace::{WorkspaceNameProvenance, WorkspaceNaming};
use serde::{Deserialize, Serialize};

use crate::error::WireBackendError;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireWorkspaceNameProvenance {
    Placeholder,
    FirstUserText,
    FirstSessionName,
    User,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceNaming {
    pub provenance: WireWorkspaceNameProvenance,
    pub revision: u64,
    pub auto_name_settled: bool,
}

impl From<&WorkspaceNaming> for WireWorkspaceNaming {
    fn from(value: &WorkspaceNaming) -> Self {
        Self {
            provenance: match value.provenance {
                WorkspaceNameProvenance::Placeholder => WireWorkspaceNameProvenance::Placeholder,
                WorkspaceNameProvenance::FirstUserText => {
                    WireWorkspaceNameProvenance::FirstUserText
                }
                WorkspaceNameProvenance::FirstSessionName => {
                    WireWorkspaceNameProvenance::FirstSessionName
                }
                WorkspaceNameProvenance::User => WireWorkspaceNameProvenance::User,
            },
            revision: value.revision,
            auto_name_settled: value.auto_name_settled,
        }
    }
}

impl WireWorkspaceNaming {
    pub fn to_api(&self) -> Result<WorkspaceNaming, WireBackendError> {
        let provenance = match self.provenance {
            WireWorkspaceNameProvenance::Placeholder => WorkspaceNameProvenance::Placeholder,
            WireWorkspaceNameProvenance::FirstUserText => WorkspaceNameProvenance::FirstUserText,
            WireWorkspaceNameProvenance::FirstSessionName => {
                WorkspaceNameProvenance::FirstSessionName
            }
            WireWorkspaceNameProvenance::User => WorkspaceNameProvenance::User,
        };
        if self.auto_name_settled == (provenance == WorkspaceNameProvenance::Placeholder) {
            return Err(WireBackendError::invalid(
                "inconsistent workspace naming settlement",
            ));
        }
        Ok(WorkspaceNaming {
            provenance,
            revision: self.revision,
            auto_name_settled: self.auto_name_settled,
        })
    }
}
