//! Canonical resource identity and placement; navigation is not resource close.

pub use crate::plugin::ResourceId;

use std::collections::HashMap;

use octarium_api::WorkspaceKey;

use crate::{
    closing::CloseCapture,
    dock::tiling::{LeafId, Projection, Rect},
    plugin::TabItem,
};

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
                        resource: identity.clone(),
                    }) == Some(&capture.leaf)
                })
            })
    }
}

pub type Destinations = crate::window::drag::TabOrder<TabItem>;

pub type LogicalResourceLookup = std::rc::Rc<dyn Fn(&ResourceId) -> Option<ResourceId>>;

#[derive(Clone, Default)]
pub struct Placements {
    pub destinations: HashMap<(WorkspaceKey, LeafId), Destinations>,
    /// Explicit restore provenance, never inferred from a missing native owner.
    /// Native body id to its canonical resource and owning leaf. The window
    /// never names a body kind: the tab kind registers its body id.
    pub bodies: HashMap<&'static str, LeafId>,
    /// Independent real resources get independent slots; not a workspace-global
    /// terminal signal. The resource owner mounts each native host exactly once.
    pub resources: HashMap<ResourcePlacementId, LeafId>,
    pub canonical: HashMap<&'static str, ResourcePlacementId>,
    /// Kind-owned logical identity. The app installs its tab-kind registry here;
    /// the window never matches resource kinds itself. A closure, not a bare
    /// function, so it can reach the installed plugin host.
    pub logical: Option<LogicalResourceLookup>,
}

impl PartialEq for Placements {
    fn eq(&self, other: &Self) -> bool {
        self.destinations == other.destinations
            && self.bodies == other.bodies
            && self.resources == other.resources
            && self.canonical == other.canonical
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ResourcePlacementId {
    pub workspace: WorkspaceKey,
    pub resource: ResourceId,
}

impl Placements {
    /// Install the app's kind registry as the source of logical identity.
    pub fn with_logical(
        mut self,
        logical: impl Fn(&ResourceId) -> Option<ResourceId> + 'static,
    ) -> Self {
        self.logical = Some(std::rc::Rc::new(logical));
        self
    }

    /// Logical replacement is kind-owned: equal resolver keys replace, and a
    /// missing resolver key falls back to exact identity.
    pub fn replaces(&self, resource: &ResourcePlacementId, known: &ResourcePlacementId) -> bool {
        if resource == known {
            return true;
        }
        if resource.workspace != known.workspace {
            return false;
        }
        let Some(logical) = &self.logical else {
            return false;
        };
        match (logical(&resource.resource), logical(&known.resource)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    /// The one presentation rule for a retained body: the item is this leaf's
    /// selected destination and the leaf surface matches what the kind renders
    /// into. Features pass their own item and expectation, never re-derive it.
    pub fn presents(
        &self,
        workspace: &WorkspaceKey,
        leaf: LeafId,
        item: &TabItem,
        primary_surface: bool,
        surface: LeafSurface,
    ) -> bool {
        let expected = match surface {
            LeafSurface::Primary => primary_surface,
            LeafSurface::Secondary => !primary_surface,
        };
        expected
            && self
                .destinations
                .get(&(workspace.clone(), leaf))
                .and_then(|tabs| tabs.selected.as_ref())
                .is_some_and(|selected| selected == item)
    }

    /// Make `item` the selected destination of `leaf` and drop duplicate tabs of
    /// the same item from other leaves in this workspace.
    pub fn place_item(&mut self, workspace: &WorkspaceKey, item: &TabItem, leaf: LeafId) {
        for ((owning, other), tabs) in &mut self.destinations {
            if owning == workspace && *other != leaf {
                tabs.items.retain(|known| known != item);
                if tabs.selected.as_ref() == Some(item) {
                    tabs.selected = None;
                }
            }
        }
        let tabs = self
            .destinations
            .entry((workspace.clone(), leaf))
            .or_default();
        if !tabs.items.contains(item) {
            tabs.items.push(item.clone());
        }
        tabs.selected = Some(item.clone());
    }

    pub fn place_resource(&mut self, resource: ResourcePlacementId, leaf: LeafId) {
        // Admission must guard this SAME complete set before any mutation.
        let replaced: Vec<_> = self
            .resources
            .keys()
            .filter(|known| self.replaces(&resource, known))
            .cloned()
            .collect();
        for known in replaced {
            self.resources.remove(&known);
        }
        let mut rewritten = Vec::new();
        for (body, known) in &self.canonical {
            if self.replaces(&resource, known) {
                rewritten.push(*body);
            }
        }
        for body in rewritten {
            self.canonical.insert(body, resource.clone());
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

/// Which surface of a leaf a retained body belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LeafSurface {
    /// The leaf's primary reading surface.
    Primary,
    /// The Dock content beside the primary surface.
    Secondary,
}

impl ResourcePlacementId {
    /// Exact identity: the window compares only what the kind put in the record.
    pub fn same_identity(&self, other: &Self) -> bool {
        self == other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independent_resource_slots_do_not_clobber_and_compact_only_changes_projection() {
        use crate::dock::tiling::{Axis, Tiling};
        use octarium_api::BackendId;
        use octarium_domain::workspace::WorkspaceId;
        use octarium_ui_plugin_wire::KindId;
        let workspace = WorkspaceKey {
            backend: BackendId::parse("backend").unwrap(),
            workspace: WorkspaceId::parse("project").unwrap(),
        };
        let first = ResourcePlacementId {
            workspace: workspace.clone(),
            resource: ResourceId::new(KindId::from_static("demo"), "1"),
        };
        let second = ResourcePlacementId {
            workspace,
            resource: ResourceId::new(KindId::from_static("demo"), "2"),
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
