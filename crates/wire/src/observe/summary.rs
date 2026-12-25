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
}

impl From<&MemberSummary> for WireMemberSummary {
    fn from(value: &MemberSummary) -> Self {
        Self {
            session: (&value.session).into(),
            membership_epoch: value.membership_epoch,
            work: value.work,
            attention: value.attention,
        }
    }
}

impl WireMemberSummary {
    fn to_api(&self) -> Result<MemberSummary, WireBackendError> {
        Ok(MemberSummary {
            session: self.session.to_api()?,
            membership_epoch: self.membership_epoch,
            work: self.work,
            attention: self.attention,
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
        Self {
            workspace: (&value.workspace).into(),
            coverage: value.coverage,
            members: value.members.iter().map(Into::into).collect(),
        }
    }
}

impl WireWorkspaceMembers {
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
        Self {
            workspaces: value.workspaces.iter().map(Into::into).collect(),
        }
    }
}

impl WireInventory {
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
        match value {
            WorkspaceChange::Upsert(value) => Self::Upsert {
                value: value.into(),
            },
            WorkspaceChange::Update {
                workspace,
                coverage,
                upserts,
                removals,
            } => Self::Update {
                workspace: workspace.into(),
                coverage: *coverage,
                upserts: upserts.iter().map(Into::into).collect(),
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
