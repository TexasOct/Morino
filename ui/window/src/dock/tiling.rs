//! Pure Dock split-tree layout. Projection never rewrites topology or resource ownership.
//! `retire` is structural only: callers must first resolve every resource close.
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LeafId(pub usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SplitId(u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    pub fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Horizontal,
            Self::Top | Self::Bottom => Axis::Vertical,
        }
    }

    fn before(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Resource-neutral, ordered topology for hosts that persist layouts. Split
/// identities are deliberately absent: they belong to a live tree only.
#[derive(Clone, Debug, PartialEq)]
pub enum Topology {
    Leaf(LeafId),
    Split {
        axis: Axis,
        ratio: f32,
        first: Box<Topology>,
        second: Box<Topology>,
    },
}

#[derive(Clone, Debug, PartialEq)]
enum Node {
    Leaf(LeafId),
    Split {
        id: SplitId,
        axis: Axis,
        ratio: f32,
        first: Box<Node>,
        second: Box<Node>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tiling {
    root: Node,
    active: LeafId,
    focus_revision: u64,
    next_leaf: usize,
    next_split: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Boundary {
    pub id: SplitId,
    pub axis: Axis,
    pub rect: Rect,
    pub parent: Rect,
    pub ratio: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projection {
    pub leaves: Vec<(LeafId, Rect)>,
    pub boundaries: Vec<Boundary>,
}

impl Default for Tiling {
    fn default() -> Self {
        Self {
            root: Node::Leaf(LeafId(0)),
            active: LeafId(0),
            focus_revision: 0,
            next_leaf: 1,
            next_split: 0,
        }
    }
}

impl Tiling {
    pub fn active(&self) -> LeafId {
        self.active
    }

    pub fn focus_revision(&self) -> u64 {
        self.focus_revision
    }

    pub fn topology(&self) -> Topology {
        fn encode(node: &Node) -> Topology {
            match node {
                Node::Leaf(id) => Topology::Leaf(*id),
                Node::Split {
                    axis,
                    ratio,
                    first,
                    second,
                    ..
                } => Topology::Split {
                    axis: *axis,
                    ratio: *ratio,
                    first: Box::new(encode(first)),
                    second: Box::new(encode(second)),
                },
            }
        }
        encode(&self.root)
    }

    /// Rebuild a tree with fresh split identities and a zeroed focus revision.
    /// Reject duplicate leaves, an unknown active leaf, exhausted leaf IDs and
    /// invalid ratios. Host-specific storage and resource limits stay outside.
    pub fn from_topology(topology: Topology, active: LeafId) -> Option<Self> {
        fn decode(
            topology: Topology,
            leaves: &mut HashSet<LeafId>,
            next_split: &mut u64,
        ) -> Option<Node> {
            Some(match topology {
                Topology::Leaf(id) if leaves.insert(id) => Node::Leaf(id),
                Topology::Split {
                    axis,
                    ratio,
                    first,
                    second,
                } if (0.0..=1.0).contains(&ratio) => {
                    let id = SplitId(*next_split);
                    *next_split += 1;
                    Node::Split {
                        id,
                        axis,
                        ratio,
                        first: Box::new(decode(*first, leaves, next_split)?),
                        second: Box::new(decode(*second, leaves, next_split)?),
                    }
                }
                _ => return None,
            })
        }
        let mut leaves = HashSet::new();
        let mut next_split = 0;
        let root = decode(topology, &mut leaves, &mut next_split)?;
        if !leaves.contains(&active) {
            return None;
        }
        let next_leaf = leaves.iter().map(|id| id.0).max()?.checked_add(1)?;
        Some(Self {
            root,
            active,
            focus_revision: 0,
            next_leaf,
            next_split,
        })
    }

    pub fn leaves(&self) -> Vec<LeafId> {
        let mut leaves = Vec::new();
        self.root.collect(&mut leaves);
        leaves
    }

    pub fn contains(&self, id: LeafId) -> bool {
        self.leaves().contains(&id)
    }

    pub fn focus(&mut self, id: LeafId) {
        if self.active != id && self.contains(id) {
            self.active = id;
            self.focus_revision += 1;
        }
    }

    pub fn split(&mut self, leaf: LeafId, axis: Axis, leaf_limit: usize) -> Option<LeafId> {
        self.split_at(
            leaf,
            match axis {
                Axis::Horizontal => Edge::Right,
                Axis::Vertical => Edge::Bottom,
            },
            leaf_limit,
        )
    }

    /// Retained native-host registries never reuse a leaf index after restore.
    pub fn reserve_leaf_ids(&mut self, count: usize) {
        self.next_leaf = self.next_leaf.max(count);
    }

    /// Split only when the next leaf index is below the host's exclusive limit.
    pub fn split_at(&mut self, leaf: LeafId, edge: Edge, leaf_limit: usize) -> Option<LeafId> {
        self.split_at_with_ratio(leaf, edge, leaf_limit, 0.5)
    }

    /// Seed the leading child's share without changing drag or resize behavior.
    pub fn split_at_with_ratio(
        &mut self,
        leaf: LeafId,
        edge: Edge,
        leaf_limit: usize,
        leading_ratio: f32,
    ) -> Option<LeafId> {
        if !self.contains(leaf)
            || self.next_leaf >= leaf_limit
            || !(0.0..=1.0).contains(&leading_ratio)
        {
            return None;
        }
        let next = LeafId(self.next_leaf);
        let next_leaf = self.next_leaf.checked_add(1)?;
        let next_split = self.next_split.checked_add(1)?;
        let mut root = self.root.clone();
        root.insert(leaf, next, SplitId(self.next_split), edge, leading_ratio);
        self.root = root;
        self.next_leaf = next_leaf;
        self.next_split = next_split;
        self.focus(next);
        Some(next)
    }

    /// Move an existing pane, never its native hosts or just its selected tab.
    pub fn relocate(&mut self, source: LeafId, target: LeafId, edge: Edge) -> bool {
        if source == target || !self.contains(source) || !self.contains(target) {
            return false;
        }
        let Some(next_split) = self.next_split.checked_add(1) else {
            return false;
        };
        let mut root = self.root.clone();
        root.remove(source, &mut None);
        root.insert(target, source, SplitId(self.next_split), edge, 0.5);
        self.root = root;
        self.next_split = next_split;
        self.focus(source);
        true
    }

    /// No backend action. The custody owner calls this only after successful close.
    pub fn retire(&mut self, leaf: LeafId) -> Option<LeafId> {
        if !self.contains(leaf) {
            return None;
        }
        let leaves = self.leaves();
        if leaves.len() == 1 {
            let next = LeafId(self.next_leaf);
            self.next_leaf = self.next_leaf.checked_add(1)?;
            self.root = Node::Leaf(next);
            self.focus(next);
            return Some(next);
        }
        let mut neighbor = None;
        self.root.remove(leaf, &mut neighbor);
        if self.active == leaf {
            self.focus(neighbor.expect("removed leaf has sibling"));
        }
        Some(self.active)
    }

    pub fn project(&self, width: f32, height: f32, gap: f32, minimum: f32) -> Projection {
        let width = finite_extent(width);
        let height = finite_extent(height);
        let mut out = Projection::default();
        self.root.project(
            Rect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            finite_extent(gap),
            finite_extent(minimum),
            &mut out,
        );
        out
    }

    /// Compact projection is reversible and does not mutate the desktop tree.
    pub fn display(&self, width: f32, height: f32, gap: f32, minimum: f32) -> Projection {
        let (required_w, required_h) = self.root.minimum(minimum, gap);
        if width < required_w || height < required_h {
            Projection {
                leaves: vec![(
                    self.active,
                    Rect {
                        width: finite_extent(width),
                        height: finite_extent(height),
                        ..Rect::default()
                    },
                )],
                boundaries: Vec::new(),
            }
        } else {
            self.project(width, height, gap, minimum)
        }
    }

    pub fn resize(&mut self, id: SplitId, ratio: f32) {
        if ratio.is_finite() {
            self.root.resize(id, ratio.clamp(0.0, 1.0));
        }
    }
}

fn finite_extent(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

impl Node {
    fn insert(&mut self, target: LeafId, source: LeafId, split: SplitId, edge: Edge, ratio: f32) {
        let (first, second) = if edge.before() {
            (source, target)
        } else {
            (target, source)
        };
        self.replace(
            target,
            Node::Split {
                id: split,
                axis: edge.axis(),
                ratio,
                first: Box::new(Node::Leaf(first)),
                second: Box::new(Node::Leaf(second)),
            },
        );
    }

    fn collect(&self, out: &mut Vec<LeafId>) {
        match self {
            Self::Leaf(id) => out.push(*id),
            Self::Split { first, second, .. } => {
                first.collect(out);
                second.collect(out);
            }
        }
    }
    fn first(&self) -> LeafId {
        match self {
            Self::Leaf(id) => *id,
            Self::Split { first, .. } => first.first(),
        }
    }
    fn replace(&mut self, leaf: LeafId, node: Node) {
        match self {
            Self::Leaf(id) if *id == leaf => *self = node,
            Self::Split { first, second, .. } => {
                let mut ids = Vec::new();
                first.collect(&mut ids);
                if ids.contains(&leaf) {
                    first.replace(leaf, node);
                } else {
                    second.replace(leaf, node);
                }
            }
            _ => {}
        }
    }
    fn remove(&mut self, leaf: LeafId, neighbor: &mut Option<LeafId>) {
        if let Self::Split { first, second, .. } = self {
            if **first == Self::Leaf(leaf) {
                *neighbor = Some(second.first());
                *self = *second.clone();
            } else if **second == Self::Leaf(leaf) {
                *neighbor = Some(first.first());
                *self = *first.clone();
            } else {
                first.remove(leaf, neighbor);
                if neighbor.is_none() {
                    second.remove(leaf, neighbor);
                }
            }
        }
    }

    fn minimum(&self, min: f32, gap: f32) -> (f32, f32) {
        match self {
            Self::Leaf(_) => (min, min),
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                let (aw, ah) = first.minimum(min, gap);
                let (bw, bh) = second.minimum(min, gap);
                match axis {
                    Axis::Horizontal => (aw + bw + gap, ah.max(bh)),
                    Axis::Vertical => (aw.max(bw), ah + bh + gap),
                }
            }
        }
    }

    fn project(&self, rect: Rect, gap: f32, min: f32, out: &mut Projection) {
        match self {
            Self::Leaf(id) => out.leaves.push((*id, rect)),
            Self::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => {
                let horizontal = *axis == Axis::Horizontal;
                let extent = if horizontal { rect.width } else { rect.height };
                let gap = gap.min(extent);
                let available = extent - gap;
                let (aw, ah) = first.minimum(min, gap);
                let (bw, bh) = second.minimum(min, gap);
                let (a, b) = if horizontal { (aw, bw) } else { (ah, bh) };
                let offset = if available >= a + b {
                    (available * ratio).clamp(a, available - b)
                } else {
                    available * ratio
                };
                let mut first_rect = rect;
                let mut second_rect = rect;
                let mut boundary = rect;
                if horizontal {
                    first_rect.width = offset;
                    second_rect.x += offset + gap;
                    second_rect.width = available - offset;
                    boundary.x += offset;
                    boundary.width = gap;
                } else {
                    first_rect.height = offset;
                    second_rect.y += offset + gap;
                    second_rect.height = available - offset;
                    boundary.y += offset;
                    boundary.height = gap;
                }
                out.boundaries.push(Boundary {
                    id: *id,
                    axis: *axis,
                    rect: boundary,
                    parent: rect,
                    ratio: if available > 0.0 {
                        offset / available
                    } else {
                        *ratio
                    },
                });
                first.project(first_rect, gap, min, out);
                second.project(second_rect, gap, min, out);
            }
        }
    }
    fn resize(&mut self, target: SplitId, value: f32) {
        if let Self::Split {
            id,
            ratio,
            first,
            second,
            ..
        } = self
        {
            if *id == target {
                *ratio = value;
            } else {
                first.resize(target, value);
                second.resize(target, value);
            }
        }
    }
}

#[cfg(test)]
mod tests;
