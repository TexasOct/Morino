//! Business-agnostic geometry a native panel reads: leaf rects, split
//! boundaries and the placement of resources in leaves.
//!
//! This is the surface half of what a retained native view needs from a
//! window. It names no feature: a terminal or an editor maps its own
//! resources onto these keys.

use std::{collections::BTreeMap, rc::Rc};

use crate::{
    frame::state::{FrameState, LeafId, SplitAxis},
    plugin::InstanceKey,
    plugin::ResourceKey,
};

/// A rectangle in logical points.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn from_array([x, y, width, height]: [f32; 4]) -> Self {
        Self::new(x, y, width, height)
    }

    pub fn to_array(self) -> [f32; 4] {
        [self.x, self.y, self.width, self.height]
    }

    pub fn contains(self, [x, y]: [f32; 2]) -> bool {
        x >= self.x && x <= self.x + self.width && y >= self.y && y <= self.y + self.height
    }

    pub fn inset(self, amount: f32) -> Self {
        Self::new(
            self.x + amount,
            self.y + amount,
            (self.width - amount * 2.0).max(0.0),
            (self.height - amount * 2.0).max(0.0),
        )
    }
}

/// One split line between sibling leaves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Boundary {
    pub axis: SplitAxis,
    /// The divider's own hit rect.
    pub rect: Rect,
    /// The leaves on either side, in tree order.
    pub first: LeafId,
    pub second: LeafId,
}

/// The frame as geometry: every visible leaf and every split boundary.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projection {
    pub leaves: Vec<(LeafId, Rect)>,
    pub boundaries: Vec<Boundary>,
}

impl Projection {
    pub fn leaf(&self, leaf: LeafId) -> Option<Rect> {
        self.leaves
            .iter()
            .find(|(id, _)| *id == leaf)
            .map(|(_, rect)| *rect)
    }

    pub fn leaf_at(&self, point: [f32; 2]) -> Option<LeafId> {
        self.leaves
            .iter()
            .find(|(_, rect)| rect.contains(point))
            .map(|(leaf, _)| *leaf)
    }
}

/// Kind-owned logical identity resolver.
pub type LogicalResolver = Rc<dyn Fn(&ResourceKey) -> Option<ResourceKey>>;

/// Where resources live in the tiling.
///
/// The key is the instance identity, so a native panel can ask about its own
/// workspace scope without the frame learning a feature kind.
#[derive(Clone, Default)]
pub struct Placements {
    pub resources: BTreeMap<InstanceKey, LeafId>,
    /// The canonical instance of each provider kind.
    pub canonical: BTreeMap<&'static str, InstanceKey>,
    /// Each leaf's ordered tab list.
    pub destinations: BTreeMap<LeafId, Vec<ResourceKey>>,
    /// Kind-owned logical identity, installed by the composition root. Equal
    /// logical keys replace each other even when the resource kinds differ.
    logical: Option<LogicalResolver>,
}

impl PartialEq for Placements {
    fn eq(&self, other: &Self) -> bool {
        self.resources == other.resources
            && self.canonical == other.canonical
            && self.destinations == other.destinations
    }
}

impl std::fmt::Debug for Placements {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Placements")
            .field("resources", &self.resources)
            .field("canonical", &self.canonical)
            .field("destinations", &self.destinations)
            .field("logical", &self.logical.is_some())
            .finish()
    }
}

impl Placements {
    pub fn leaf_of(&self, key: &InstanceKey) -> Option<LeafId> {
        self.resources.get(key).copied()
    }

    pub fn canonical(&self, kind: &str) -> Option<&InstanceKey> {
        self.canonical.get(kind)
    }

    /// The one presentation rule: the instance is placed in `leaf` and its
    /// resource is one of that leaf's tabs.
    pub fn presents(&self, key: &InstanceKey, leaf: LeafId) -> bool {
        self.leaf_of(key) == Some(leaf)
            && self
                .destinations
                .get(&leaf)
                .is_some_and(|items| items.contains(&key.resource))
    }

    pub fn tabs(&self, leaf: LeafId) -> &[ResourceKey] {
        self.destinations
            .get(&leaf)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Install the app's kind registry as the source of logical identity.
    pub fn with_logical(
        mut self,
        logical: impl Fn(&ResourceKey) -> Option<ResourceKey> + 'static,
    ) -> Self {
        self.logical = Some(Rc::new(logical));
        self
    }

    /// Whether `resource` is the same logical tab as `known`: exact identity,
    /// or the kind-owned resolver maps them together inside one workspace.
    pub fn replaces(&self, resource: &InstanceKey, known: &InstanceKey) -> bool {
        if resource == known {
            return true;
        }
        if resource.workspace_scope != known.workspace_scope {
            return false;
        }
        let Some(logical) = &self.logical else {
            return false;
        };
        match (logical(&resource.resource), logical(&known.resource)) {
            (Some(resource), Some(known)) => resource == known,
            _ => false,
        }
    }

    pub fn insert(&mut self, key: InstanceKey, leaf: LeafId) {
        self.canonical
            .entry(key.resource.kind)
            .or_insert_with(|| key.clone());
        self.resources.insert(key, leaf);
    }

    pub fn remove(&mut self, key: &InstanceKey) {
        self.resources.remove(key);
        if self.canonical.get(key.resource.kind) == Some(key) {
            self.canonical.remove(key.resource.kind);
        }
    }
}

impl FrameState {
    /// The current geometry of the tiling, respecting maximize.
    pub fn projection(&self) -> Projection {
        let leaves = self
            .leaf_rects()
            .into_iter()
            .map(|(leaf, rect)| (leaf, Rect::from_array(rect)))
            .collect();
        let boundaries = if self.maximized_leaf().is_some() {
            Vec::new()
        } else {
            self.tiling()
                .boundaries(self.viewport(), crate::frame::state::DIVIDER_GAP)
                .into_iter()
                .map(|(axis, rect, first, second)| Boundary {
                    axis,
                    rect: Rect::from_array(rect),
                    first,
                    second,
                })
                .collect()
        };
        Projection { leaves, boundaries }
    }

    /// Where every instance currently sits.
    pub fn placements(&self) -> Placements {
        let mut placements = Placements::default();
        for instance in self.instances() {
            placements.insert(instance.key.clone(), instance.leaf);
        }
        for (leaf, pane) in self.panes() {
            placements.destinations.insert(*leaf, pane.items.clone());
        }
        placements
    }

    /// The leaf a resource is placed in, if any.
    pub fn leaf_of(&self, key: &InstanceKey) -> Option<LeafId> {
        self.instance(key).map(|instance| instance.leaf)
    }

    /// The first resource of a kind, used as a native body's canonical owner.
    pub fn canonical_of(&self, kind: &str) -> Option<&InstanceKey> {
        self.instances()
            .find(|instance| instance.key.resource.kind == kind)
            .map(|instance| &instance.key)
    }

    /// Resources addressed by key, for a native layer that speaks in them.
    pub fn resources(&self) -> impl Iterator<Item = (&InstanceKey, &ResourceKey)> {
        self.instances()
            .map(|instance| (&instance.key, &instance.key.resource))
    }
}

#[cfg(test)]
mod tests {
    use super::Placements;
    use crate::plugin::{InstanceKey, ResourceKey};

    #[test]
    fn logical_identity_replaces_only_inside_one_workspace() {
        let placements = Placements::default().with_logical(|resource| match resource.kind {
            "editor" | "preview" => Some(ResourceKey::new("document", resource.key.clone())),
            _ => None,
        });
        let workspace = Some("workspace".to_owned());
        let editor = InstanceKey::new(workspace.clone(), ResourceKey::new("editor", "a"));
        let preview = InstanceKey::new(workspace, ResourceKey::new("preview", "a"));
        let elsewhere = InstanceKey::new(Some("other".to_owned()), ResourceKey::new("editor", "a"));
        assert!(placements.replaces(&editor, &editor));
        assert!(placements.replaces(&editor, &preview));
        assert!(!placements.replaces(&editor, &elsewhere));
    }
}
