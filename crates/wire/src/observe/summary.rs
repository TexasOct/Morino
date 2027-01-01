use std::num::NonZeroU64;

use morino_api::observe::summary::{
    Attention, Coverage, Inventory, MemberSummary, Work, WorkspaceChange, WorkspaceMembers,
};
use serde::{Deserialize, Serialize};

use crate::{
    error::WireBackendError,
    ids::{WireSessionKey, WireWorkspaceKey},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireMemberSummary {
    pub session: WireSessionKey,
    pub membership_epoch: NonZeroU64,
    pub work: Work,
    pub attention: Attention,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome_preview: Option<String>,
}

impl From<&MemberSummary> for WireMemberSummary {
    fn from(value: &MemberSummary) -> Self {
        Self::from_api_for_schema(value, crate::WIRE_SCHEMA_VERSION)
    }
}

impl WireMemberSummary {
    /// Encodes a member summary while omitting fields unsupported by `wire_schema`.
    pub fn from_api_for_schema(value: &MemberSummary, wire_schema: u32) -> Self {
        Self {
            session: (&value.session).into(),
            membership_epoch: value.membership_epoch,
            work: value.work,
            attention: value.attention,
            outcome_preview: (wire_schema >= crate::WIRE_SCHEMA_MEMBER_OUTCOME_PREVIEW)
                .then(|| value.outcome_preview.clone())
                .flatten(),
        }
    }

    fn to_api(&self) -> Result<MemberSummary, WireBackendError> {
        morino_api::observe::summary::validate_outcome_preview(self.outcome_preview.as_deref())
            .map_err(|error| WireBackendError::invalid(error.to_string()))?;
        Ok(MemberSummary {
            session: self.session.to_api()?,
            membership_epoch: self.membership_epoch,
            work: self.work,
            attention: self.attention,
            outcome_preview: self.outcome_preview.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireWorkspaceMembers {
    pub workspace: WireWorkspaceKey,
    pub coverage: Coverage,
    pub members: Vec<WireMemberSummary>,
}

impl From<&WorkspaceMembers> for WireWorkspaceMembers {
    fn from(value: &WorkspaceMembers) -> Self {
        Self::from_api_for_schema(value, crate::WIRE_SCHEMA_VERSION)
    }
}

impl WireWorkspaceMembers {
    /// Encodes workspace members while omitting fields unsupported by `wire_schema`.
    pub fn from_api_for_schema(value: &WorkspaceMembers, wire_schema: u32) -> Self {
        Self {
            workspace: (&value.workspace).into(),
            coverage: value.coverage,
            members: value
                .members
                .iter()
                .map(|member| WireMemberSummary::from_api_for_schema(member, wire_schema))
                .collect(),
        }
    }

    fn to_api(&self) -> Result<WorkspaceMembers, WireBackendError> {
        Ok(WorkspaceMembers {
            workspace: self.workspace.to_api()?,
            coverage: self.coverage,
            members: self
                .members
                .iter()
                .map(WireMemberSummary::to_api)
                .collect::<Result<_, _>>()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireInventory {
    pub workspaces: Vec<WireWorkspaceMembers>,
}

impl From<&Inventory> for WireInventory {
    fn from(value: &Inventory) -> Self {
        Self::from_api_for_schema(value, crate::WIRE_SCHEMA_VERSION)
    }
}

impl WireInventory {
    /// Encodes an inventory while omitting fields unsupported by `wire_schema`.
    pub fn from_api_for_schema(value: &Inventory, wire_schema: u32) -> Self {
        Self {
            workspaces: value
                .workspaces
                .iter()
                .map(|workspace| WireWorkspaceMembers::from_api_for_schema(workspace, wire_schema))
                .collect(),
        }
    }

    pub(super) fn to_api(&self) -> Result<Inventory, WireBackendError> {
        Ok(Inventory {
            workspaces: self
                .workspaces
                .iter()
                .map(WireWorkspaceMembers::to_api)
                .collect::<Result<_, _>>()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireWorkspaceChange {
    Upsert {
        value: WireWorkspaceMembers,
    },
    Update {
        workspace: WireWorkspaceKey,
        coverage: Coverage,
        upserts: Vec<WireMemberSummary>,
        removals: Vec<WireSessionKey>,
    },
    Remove {
        workspace: WireWorkspaceKey,
    },
}

impl From<&WorkspaceChange> for WireWorkspaceChange {
    fn from(value: &WorkspaceChange) -> Self {
        Self::from_api_for_schema(value, crate::WIRE_SCHEMA_VERSION)
    }
}

impl WireWorkspaceChange {
    /// Encodes a workspace change while omitting fields unsupported by `wire_schema`.
    pub fn from_api_for_schema(value: &WorkspaceChange, wire_schema: u32) -> Self {
        match value {
            WorkspaceChange::Upsert(value) => Self::Upsert {
                value: WireWorkspaceMembers::from_api_for_schema(value, wire_schema),
            },
            WorkspaceChange::Update {
                workspace,
                coverage,
                upserts,
                removals,
            } => Self::Update {
                workspace: workspace.into(),
                coverage: *coverage,
                upserts: upserts
                    .iter()
                    .map(|member| WireMemberSummary::from_api_for_schema(member, wire_schema))
                    .collect(),
                removals: removals.iter().map(Into::into).collect(),
            },
            WorkspaceChange::Remove(workspace) => Self::Remove {
                workspace: workspace.into(),
            },
        }
    }
}

impl WireWorkspaceChange {
    pub(super) fn into_api(self) -> Result<WorkspaceChange, WireBackendError> {
        Ok(match self {
            Self::Upsert { value } => WorkspaceChange::Upsert(value.to_api()?),
            Self::Update {
                workspace,
                coverage,
                upserts,
                removals,
            } => WorkspaceChange::Update {
                workspace: workspace.to_api()?,
                coverage,
                upserts: upserts
                    .iter()
                    .map(WireMemberSummary::to_api)
                    .collect::<Result<_, _>>()?,
                removals: removals
                    .iter()
                    .map(WireSessionKey::to_api)
                    .collect::<Result<_, _>>()?,
            },
            Self::Remove { workspace } => WorkspaceChange::Remove(workspace.to_api()?),
        })
    }
}
