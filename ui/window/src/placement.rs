//! Canonical resource identity and placement; navigation is not resource close.

use std::collections::{HashMap, HashSet};

use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_domain::workspace::{BrowserTabId, BrowserUrl, WorkspaceFileId};
use octarium_ui_surface::dock::tiling::{LeafId, Projection, Rect};

use crate::{closing::CloseCapture, pane::PaneItem};

impl Placements {
    /// Shared exact-leaf fence for fresh captures and later confirmation.
    pub fn owns_capture(&self, capture: &CloseCapture) -> bool {
        capture
            .background
            .iter()
            .all(|resource| self.resources.get(resource) == Some(&capture.leaf))
            && capture.resources.iter().all(|(_, identity)| {
                capture.workspace.as_ref().is_some_and(|workspace| {
                    self.resources.get(&ResourcePlacementId {
                        workspace: workspace.clone(),
                        identity: identity.clone(),
                    }) == Some(&capture.leaf)
                })
            })
    }
}

pub type Destinations = octarium_ui_surface::window::drag::TabOrder<PaneItem>;

#[derive(Clone, Default, PartialEq)]
pub struct Placements {
    pub destinations: HashMap<(WorkspaceKey, LeafId), Destinations>,
    /// Explicit restore provenance, never inferred from a missing native owner.
    pub unopened_files: HashSet<(WorkspaceKey, WorkspaceFileId)>,
    /// Native body id to its canonical resource and owning leaf. The window
    /// never names a body kind: the tab kind registers its body id.
    pub bodies: HashMap<&'static str, LeafId>,
    /// Independent real resources get independent slots; not a workspace-global
    /// terminal signal. The resource owner mounts each native host exactly once.
    pub resources: HashMap<ResourcePlacementId, LeafId>,
    pub canonical: HashMap<&'static str, ResourcePlacementId>,
}

pub type BrowserUrls = HashMap<(WorkspaceKey, BrowserTabId), BrowserUrl>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ResourcePlacementId {
    pub workspace: WorkspaceKey,
    pub identity: ResourceIdentity,
}

impl ResourceIdentity {
    /// The registered close kind for this identity.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Session { .. } => "session",
            Self::File { .. } => "file",
            Self::Terminal { .. } => "terminal",
            Self::Dock { kind, .. } => kind,
        }
    }
}

impl ResourcePlacementId {
    /// Successful settlement ignores only observational transcript revision.
    /// Capture and confirmation continue using full exact identity equality.
    pub fn same_close_owner(&self, other: &Self) -> bool {
        self.workspace == other.workspace
            && match (&self.identity, &other.identity) {
                (
                    ResourceIdentity::Session {
                        authority_request: a,
                        key: ak,
                        service: aservice,
                        incarnation: ai,
                        generation: ag,
                        ..
                    },
                    ResourceIdentity::Session {
                        authority_request: b,
                        key: bk,
                        service: bservice,
                        incarnation: bi,
                        generation: bg,
                        ..
                    },
                ) => a == b && ak == bk && aservice == bservice && ai == bi && ag == bg,
                _ => self.identity == other.identity,
            }
    }

    /// Logical replacement is workspace-local; receipt identity stays exact.
    pub fn replaces(&self, known: &Self) -> bool {
        self.workspace == known.workspace
            && match (&self.identity, &known.identity) {
                (
                    ResourceIdentity::Session { key: a, .. },
                    ResourceIdentity::Session { key: b, .. },
                ) => a == b,
                (
                    ResourceIdentity::File { file: a, .. },
                    ResourceIdentity::File { file: b, .. },
                ) => a == b,
                _ => self.identity == known.identity,
            }
    }
}

impl Placements {
    pub fn place_resource(&mut self, resource: ResourcePlacementId, leaf: LeafId) {
        if let ResourceIdentity::File { file, .. } = &resource.identity {
            self.unopened_files
                .remove(&(resource.workspace.clone(), file.clone()));
        }
        // Admission must guard this SAME complete set before any mutation.
        self.resources.retain(|known, _| !resource.replaces(known));
        for known in self.canonical.values_mut() {
            if resource.replaces(known) {
                *known = resource.clone();
            }
        }
        self.resources.insert(resource, leaf);
    }

    pub fn resource_rect(
        &self,
        resource: &ResourcePlacementId,
        projection: &Projection,
    ) -> Option<Rect> {
        let id = self.resources.get(resource)?;
        projection
            .leaves
            .iter()
            .find(|(leaf, _)| leaf == id)
            .map(|(_, rect)| *rect)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ResourceIdentity {
    Session {
        /// Immutable workspace acquisition request, never the active selection.
        authority_request: u64,
        key: SessionKey,
        service: Option<ServiceId>,
        incarnation: Option<u64>,
        generation: Option<u64>,
        revision: u64,
    },
    File {
        file: WorkspaceFileId,
        incarnation: u64,
    },
    Terminal {
        binding_request: u64,
    },
    /// A kind that renders entirely inside the Dock and owns no backend
    /// resource of the window's own. Its registered merge key is the whole
    /// placement identity: every tab of that kind with one key is one window.
    Dock {
        kind: &'static str,
        key: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_resource_slots_do_not_clobber_and_compact_only_changes_projection() {
        use octarium_api::BackendId;
        use octarium_domain::workspace::WorkspaceId;
        use octarium_ui_surface::dock::tiling::{Axis, Tiling};
        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::parse("project").unwrap(),
        };
        let first = ResourcePlacementId {
            workspace: workspace.clone(),
            identity: ResourceIdentity::Terminal { binding_request: 1 },
        };
        let second = ResourcePlacementId {
            workspace,
            identity: ResourceIdentity::Terminal { binding_request: 2 },
        };
        let mut tree = Tiling::default();
        let right = tree.split(LeafId(0), Axis::Horizontal, usize::MAX).unwrap();
        let mut placements = Placements::default();
        placements.place_resource(first.clone(), LeafId(0));
        placements.place_resource(second.clone(), right);
        let wide = tree.display(1200.0, 900.0, 8.0, 240.0);
        let a = placements.resource_rect(&first, &wide).unwrap();
        let b = placements.resource_rect(&second, &wide).unwrap();
        assert!(a.x + a.width <= b.x);
        let before = placements.clone();
        let compact = tree.display(400.0, 400.0, 8.0, 240.0);
        assert_eq!(placements.resource_rect(&first, &compact), None);
        assert!(placements.resource_rect(&second, &compact).is_some());
        assert!(placements == before);
        placements.place_resource(first.clone(), right);
        assert_eq!(placements.resources.len(), 2);
        assert_eq!(placements.resources[&second], right);
        assert_eq!(placements.resource_rect(&first, &wide), Some(b));
    }
}
