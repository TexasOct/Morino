//! Project-local order reduction. This has no daemon mutation effect.

use octarium_api::{BackendId, WorkspaceKey};
use octarium_domain::workspace::{ProjectId, WorkspaceId};
use octarium_ui_core::store::ProjectKey;

use super::{ProjectScope, Refusal};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grouping {
    ByProject,
    ByStatus,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MoveWithinProject {
    pub project: ProjectScope,
    pub moved: WorkspaceKey,
    pub before: Option<WorkspaceKey>,
    pub expected_order_revision: u64,
}

/// Borrowed Store/registry inputs, scoped to the backend and target project.
/// `visible` is the currently visible and active registry projection, already
/// in stable append order. `ordered` can still contain invisible members.
pub struct OrderView<'a> {
    pub grouping: Grouping,
    pub project: &'a ProjectScope,
    pub registry_backend: &'a BackendId,
    pub visible: &'a [(WorkspaceId, ProjectId)],
    pub revision: u64,
}

impl MoveWithinProject {
    /// Validate at the point of drop. Only the Store computes and commits the resulting order.
    pub fn validate(&self, view: &OrderView<'_>) -> Result<(), Refusal> {
        if view.project != &self.project || view.registry_backend != &self.project.backend {
            return Err(Refusal::WrongScope);
        }
        if view.grouping != Grouping::ByProject || self.expected_order_revision != view.revision {
            return Err(Refusal::Stale);
        }
        for key in std::iter::once(&self.moved).chain(self.before.as_ref()) {
            if key.backend != self.project.backend {
                return Err(Refusal::WrongScope);
            }
            match view.visible.iter().find(|(id, _)| id == &key.workspace) {
                Some((_, owner)) if owner == &self.project.project => (),
                Some(_) => return Err(Refusal::WrongScope),
                None => return Err(Refusal::Stale),
            }
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct MoveProject {
    pub backend: BackendId,
    pub moved: ProjectKey,
    pub before: Option<ProjectKey>,
    pub expected_order_revision: u64,
}

/// Borrowed Store/registry inputs, scoped to the backend. `visible` is the
/// currently visible and active registry projection, already in stable order.
pub struct ProjectListView<'a> {
    pub grouping: Grouping,
    pub registry_backend: &'a BackendId,
    pub visible: &'a [ProjectId],
    pub revision: u64,
}

impl MoveProject {
    /// Validate at the point of drop. Only the Store computes and commits the resulting order.
    pub fn validate(&self, view: &ProjectListView<'_>) -> Result<(), Refusal> {
        if view.registry_backend != &self.backend {
            return Err(Refusal::WrongScope);
        }
        if view.grouping != Grouping::ByProject || self.expected_order_revision != view.revision {
            return Err(Refusal::Stale);
        }
        for key in std::iter::once(&self.moved).chain(self.before.as_ref()) {
            if key.backend != self.backend {
                return Err(Refusal::WrongScope);
            }
            if !view.visible.contains(&key.project) {
                return Err(Refusal::Stale);
            }
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct MoveGlobalProject {
    pub moved: ProjectKey,
    pub before: Option<ProjectKey>,
    pub expected_order_revision: u64,
}

/// Borrowed Store/registry inputs across all connected daemons. `visible` is
/// the currently visible project list in stable presentation order.
pub struct GlobalProjectListView<'a> {
    pub grouping: Grouping,
    pub visible: &'a [ProjectKey],
    pub revision: u64,
}

impl MoveGlobalProject {
    /// Validate at the point of drop. Only the Store computes and commits the resulting order.
    pub fn validate(&self, view: &GlobalProjectListView<'_>) -> Result<(), Refusal> {
        if view.grouping != Grouping::ByProject || self.expected_order_revision != view.revision {
            return Err(Refusal::Stale);
        }
        for key in std::iter::once(&self.moved).chain(self.before.as_ref()) {
            if !view.visible.contains(key) {
                return Err(Refusal::Stale);
            }
        }
        Ok(())
    }
}
