//! Tiling layout tree, split ratios, geometry projection, and handle math.

use std::collections::BTreeMap;

use morino_ui_kit::style::StatusLight;
use serde::{Deserialize, Serialize};

use crate::{
    frame::{
        drag::SplitEdge,
        drawer::DrawerStage,
        projection::{Boundary, Rect},
    },
    plugin::ResourceKey,
};

/// A tiling leaf.
pub type LeafId = u64;

/// Gap between two tiled leaves (floating card gutter).
pub const DIVIDER_GAP: f32 = 6.0;

/// Default split ratio (left : right) when opening a companion pane beside an active pane.
pub const DEFAULT_COMPANION_SPLIT_RATIO: f32 = 0.44;

/// Summary of one panel tucked out of the active view while another leaf is maximized.
#[derive(Clone, Debug, PartialEq)]
pub struct TuckedTab {
    pub leaf: LeafId,
    pub resource: ResourceKey,
    pub title: String,
    pub icon: Option<&'static str>,
    pub status: Option<StatusLight>,
}

/// Geometry and state of one split divider in tree order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitHandle {
    pub index: usize,
    pub axis: SplitAxis,
    pub rect: [f32; 4],
    pub ratio: f32,
    pub available: f32,
    pub min_ratio: f32,
    pub max_ratio: f32,
}

/// Why the tiling stage is currently folded to a single visible leaf.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SinglePaneReason {
    None,
    Maximized(LeafId),
    NarrowViewport(LeafId),
}

impl SinglePaneReason {
    pub fn leaf(self) -> Option<LeafId> {
        match self {
            Self::None => None,
            Self::Maximized(leaf) | Self::NarrowViewport(leaf) => Some(leaf),
        }
    }
}

/// Single-source geometric projection of the workspace stage for one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct StageGeometry {
    pub viewport: [f32; 4],
    pub tiling_viewport: [f32; 4],
    pub tree_min_size: (f32, f32),
    pub drawer: DrawerStage,
    pub single_pane: SinglePaneReason,
    pub leaf_rects: BTreeMap<LeafId, [f32; 4]>,
    pub split_handles: Vec<SplitHandle>,
    pub boundaries: Vec<Boundary>,
}

/// Which way a split divides its rectangle.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum SplitAxis {
    /// Side by side: width is divided.
    Horizontal,
    /// Stacked: height is divided.
    Vertical,
}

/// A binary tiling tree.
#[derive(Clone, Debug, PartialEq)]
pub enum TilingNode {
    Leaf(LeafId),
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<TilingNode>,
        second: Box<TilingNode>,
    },
}

impl TilingNode {
    pub fn leaf(leaf: LeafId) -> Self {
        Self::Leaf(leaf)
    }

    pub fn leaves(&self) -> Vec<LeafId> {
        let mut leaves = Vec::new();
        self.collect_leaves(&mut leaves);
        leaves
    }

    fn collect_leaves(&self, leaves: &mut Vec<LeafId>) {
        match self {
            Self::Leaf(leaf) => leaves.push(*leaf),
            Self::Split { first, second, .. } => {
                first.collect_leaves(leaves);
                second.collect_leaves(leaves);
            }
        }
    }

    /// Reassign leaf IDs in tree pre-order using `order`, which must be an exact
    /// permutation of [`Self::leaves`].
    pub fn reorder_leaves(&mut self, order: &[LeafId]) -> bool {
        let mut current = self.leaves();
        let mut target = order.to_vec();
        current.sort_unstable();
        target.sort_unstable();
        if current.len() != order.len() || current != target {
            return false;
        }
        let mut iter = order.iter().copied();
        self.apply_leaf_order(&mut iter);
        true
    }

    fn apply_leaf_order(&mut self, order: &mut impl Iterator<Item = LeafId>) {
        match self {
            Self::Leaf(id) => {
                if let Some(next) = order.next() {
                    *id = next;
                }
            }
            Self::Split { first, second, .. } => {
                first.apply_leaf_order(order);
                second.apply_leaf_order(order);
            }
        }
    }

    pub fn contains(&self, leaf: LeafId) -> bool {
        match self {
            Self::Leaf(id) => *id == leaf,
            Self::Split { first, second, .. } => first.contains(leaf) || second.contains(leaf),
        }
    }

    /// Replace one leaf; false when it is not in the tree.
    pub fn replace_leaf(&mut self, leaf: LeafId, replacement: TilingNode) -> bool {
        match self {
            Self::Leaf(id) if *id == leaf => {
                *self = replacement;
                true
            }
            Self::Leaf(_) => false,
            Self::Split { first, second, .. } => {
                first.replace_leaf(leaf, replacement.clone())
                    || second.replace_leaf(leaf, replacement)
            }
        }
    }

    /// Wrap this entire tree against an outer edge with `fresh`.
    pub fn wrap_root(&mut self, edge: SplitEdge, fresh: LeafId, ratio: f32) {
        let existing = std::mem::replace(self, Self::Leaf(fresh));
        let fresh_node = Self::Leaf(fresh);
        let (first, second) = if edge.before() {
            (fresh_node, existing)
        } else {
            (existing, fresh_node)
        };
        *self = Self::Split {
            axis: edge.axis(),
            ratio: ratio.clamp(0.18, 0.82),
            first: Box::new(first),
            second: Box::new(second),
        };
    }

    /// Swap two existing leaves in place across the tree.
    pub fn swap_leaves(&mut self, a: LeafId, b: LeafId) -> bool {
        if a == b || !self.contains(a) || !self.contains(b) {
            return false;
        }
        self.swap_leaves_inner(a, b);
        true
    }

    fn swap_leaves_inner(&mut self, a: LeafId, b: LeafId) {
        match self {
            Self::Leaf(id) => {
                if *id == a {
                    *id = b;
                } else if *id == b {
                    *id = a;
                }
            }
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                if matches!(
                    (&**first, &**second),
                    (Self::Leaf(x), Self::Leaf(y))
                        if (*x == a && *y == b) || (*x == b && *y == a)
                ) {
                    *ratio = (1.0 - *ratio).clamp(0.1, 0.9);
                }
                first.swap_leaves_inner(a, b);
                second.swap_leaves_inner(a, b);
            }
        }
    }

    /// Toggle `Horizontal <-> Vertical` on the `index`-th split in tree order.
    pub fn flip_split(&mut self, index: usize) -> bool {
        let mut seen = 0;
        self.flip_split_at(&mut seen, index)
    }

    fn flip_split_at(&mut self, seen: &mut usize, index: usize) -> bool {
        match self {
            Self::Leaf(_) => false,
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                if *seen == index {
                    *axis = match *axis {
                        SplitAxis::Horizontal => SplitAxis::Vertical,
                        SplitAxis::Vertical => SplitAxis::Horizontal,
                    };
                    true
                } else {
                    *seen += 1;
                    first.flip_split_at(seen, index) || second.flip_split_at(seen, index)
                }
            }
        }
    }

    /// Swap child subtrees of the `index`-th split in tree order.
    pub fn swap_split_children(&mut self, index: usize) -> bool {
        let mut seen = 0;
        self.swap_split_children_at(&mut seen, index)
    }

    fn swap_split_children_at(&mut self, seen: &mut usize, index: usize) -> bool {
        match self {
            Self::Leaf(_) => false,
            Self::Split {
                ratio,
                first,
                second,
                ..
            } => {
                if *seen == index {
                    *ratio = (1.0 - *ratio).clamp(0.1, 0.9);
                    std::mem::swap(first, second);
                    true
                } else {
                    *seen += 1;
                    first.swap_split_children_at(seen, index)
                        || second.swap_split_children_at(seen, index)
                }
            }
        }
    }

    /// Reset all split ratios in this tree to `0.5`.
    pub fn equalize_all(&mut self) {
        if let Self::Split {
            ratio,
            first,
            second,
            ..
        } = self
        {
            *ratio = 0.5;
            first.equalize_all();
            second.equalize_all();
        }
    }

    fn axis_span_weight(&self, axis: SplitAxis) -> f32 {
        match self {
            Self::Leaf(_) => 1.0,
            Self::Split {
                axis: child_axis,
                first,
                second,
                ..
            } => {
                if *child_axis == axis {
                    first.axis_span_weight(axis) + second.axis_span_weight(axis)
                } else {
                    first
                        .axis_span_weight(axis)
                        .max(second.axis_span_weight(axis))
                }
            }
        }
    }

    /// Rebalance split ratios proportionally to each subtree's leaf span along
    /// the split axis so tiled rows/columns divide space evenly.
    pub fn rebalance_ratios(&mut self) {
        if let Self::Split {
            axis,
            ratio,
            first,
            second,
        } = self
        {
            let w1 = first.axis_span_weight(*axis);
            let w2 = second.axis_span_weight(*axis);
            *ratio = (w1 / (w1 + w2)).clamp(0.1, 0.9);
            first.rebalance_ratios();
            second.rebalance_ratios();
        }
    }

    /// The tree without `leaf`; the sibling takes the split's place.
    pub fn without_leaf(&self, leaf: LeafId) -> Option<TilingNode> {
        match self {
            Self::Leaf(id) if *id == leaf => None,
            Self::Leaf(_) => Some(self.clone()),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => match (first.without_leaf(leaf), second.without_leaf(leaf)) {
                (Some(first), Some(second)) => Some(Self::Split {
                    axis: *axis,
                    ratio: *ratio,
                    first: Box::new(first),
                    second: Box::new(second),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }

    /// Rectangles of every leaf inside `viewport`.
    pub fn rects(&self, viewport: [f32; 4], gap: f32) -> BTreeMap<LeafId, [f32; 4]> {
        let mut rects = BTreeMap::new();
        self.collect_rects(viewport, gap, &mut rects);
        rects
    }

    /// The dividers between siblings, as hit rects.
    pub fn dividers(&self, viewport: [f32; 4], gap: f32) -> Vec<[f32; 4]> {
        let mut dividers = Vec::new();
        self.collect_dividers(viewport, gap, &mut dividers);
        dividers
    }

    /// Split handles in tree pre-order (matching [`Self::set_ratio`]).
    pub fn split_handles(&self, viewport: [f32; 4], gap: f32) -> Vec<SplitHandle> {
        let mut handles = Vec::new();
        self.collect_split_handles(viewport, gap, &mut handles);
        handles
    }

    /// Bottom-up minimum `(width, height)` required to display every leaf in
    /// this tiling tree without crowding below per-leaf constraints.
    pub fn min_size<F>(&self, gap: f32, leaf_min: &F) -> (f32, f32)
    where
        F: Fn(LeafId) -> (f32, f32),
    {
        match self {
            Self::Leaf(leaf) => {
                let (w, h) = leaf_min(*leaf);
                (
                    if w.is_finite() { w.max(0.0) } else { 0.0 },
                    if h.is_finite() { h.max(0.0) } else { 0.0 },
                )
            }
            Self::Split {
                axis,
                first,
                second,
                ..
            } => {
                let (fw, fh) = first.min_size(gap, leaf_min);
                let (sw, sh) = second.min_size(gap, leaf_min);
                match axis {
                    SplitAxis::Horizontal => (fw + sw + gap, fh.max(sh)),
                    SplitAxis::Vertical => (fw.max(sw), fh + sh + gap),
                }
            }
        }
    }

    /// Project leaf rects, clamped split handles, and split boundaries together
    /// from one traversal while leaving the stored ratios untouched.
    pub fn project_clamped<F>(
        &self,
        viewport: [f32; 4],
        gap: f32,
        leaf_min: &F,
    ) -> (BTreeMap<LeafId, [f32; 4]>, Vec<SplitHandle>, Vec<Boundary>)
    where
        F: Fn(LeafId) -> (f32, f32),
    {
        let mut rects = BTreeMap::new();
        let mut handles = Vec::new();
        let mut boundaries = Vec::new();
        self.collect_projected_clamped(
            viewport,
            gap,
            leaf_min,
            &mut rects,
            &mut handles,
            &mut boundaries,
        );
        (rects, handles, boundaries)
    }

    fn collect_projected_clamped<F>(
        &self,
        rect: [f32; 4],
        gap: f32,
        leaf_min: &F,
        rects: &mut BTreeMap<LeafId, [f32; 4]>,
        handles: &mut Vec<SplitHandle>,
        boundaries: &mut Vec<Boundary>,
    ) where
        F: Fn(LeafId) -> (f32, f32),
    {
        match self {
            Self::Leaf(leaf) => {
                rects.insert(*leaf, rect);
            }
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let first_min = first.min_size(gap, leaf_min);
                let second_min = second.min_size(gap, leaf_min);
                let split = divide_split(*axis, *ratio, rect, gap, first_min, second_min);
                let index = handles.len();
                let first_leaf = first.leaves().first().copied().unwrap_or(0);
                let second_leaf = second.leaves().first().copied().unwrap_or(0);
                handles.push(SplitHandle {
                    index,
                    axis: *axis,
                    rect: split.divider_rect,
                    ratio: split.effective_ratio,
                    available: split.available,
                    min_ratio: split.min_ratio,
                    max_ratio: split.max_ratio,
                });
                boundaries.push(Boundary {
                    axis: *axis,
                    rect: Rect::from_array(split.divider_rect),
                    first: first_leaf,
                    second: second_leaf,
                });
                first.collect_projected_clamped(
                    split.first_rect,
                    gap,
                    leaf_min,
                    rects,
                    handles,
                    boundaries,
                );
                second.collect_projected_clamped(
                    split.second_rect,
                    gap,
                    leaf_min,
                    rects,
                    handles,
                    boundaries,
                );
            }
        }
    }

    fn collect_split_handles(&self, rect: [f32; 4], gap: f32, handles: &mut Vec<SplitHandle>) {
        let Self::Split {
            axis,
            ratio,
            first,
            second,
        } = self
        else {
            return;
        };
        let ratio = ratio.clamp(0.05, 0.95);
        let [x, y, width, height] = rect;
        let index = handles.len();
        match axis {
            SplitAxis::Horizontal => {
                let available = (width - gap).max(0.0);
                let first_width = (available * ratio).max(0.0);
                let second_width = (available - first_width).max(0.0);
                let first_rect = [x, y, first_width, height];
                let second_rect = [x + first_width + gap, y, second_width, height];
                handles.push(SplitHandle {
                    index,
                    axis: *axis,
                    rect: [x + first_width, y, gap, height],
                    ratio,
                    available,
                    min_ratio: 0.05,
                    max_ratio: 0.95,
                });
                first.collect_split_handles(first_rect, gap, handles);
                second.collect_split_handles(second_rect, gap, handles);
            }
            SplitAxis::Vertical => {
                let available = (height - gap).max(0.0);
                let first_height = (available * ratio).max(0.0);
                let second_height = (available - first_height).max(0.0);
                let first_rect = [x, y, width, first_height];
                let second_rect = [x, y + first_height + gap, width, second_height];
                handles.push(SplitHandle {
                    index,
                    axis: *axis,
                    rect: [x, y + first_height, width, gap],
                    ratio,
                    available,
                    min_ratio: 0.05,
                    max_ratio: 0.95,
                });
                first.collect_split_handles(first_rect, gap, handles);
                second.collect_split_handles(second_rect, gap, handles);
            }
        }
    }

    /// Set the ratio of the `index`-th split in tree order.
    pub fn set_ratio(&mut self, index: usize, ratio: f32) -> bool {
        let mut seen = 0;
        self.set_ratio_at(&mut seen, index, ratio.clamp(0.1, 0.9))
    }

    fn set_ratio_at(&mut self, seen: &mut usize, index: usize, ratio: f32) -> bool {
        match self {
            Self::Leaf(_) => false,
            Self::Split {
                ratio: current,
                first,
                second,
                ..
            } => {
                if *seen == index {
                    *current = ratio;
                    true
                } else {
                    *seen += 1;
                    first.set_ratio_at(seen, index, ratio)
                        || second.set_ratio_at(seen, index, ratio)
                }
            }
        }
    }

    /// Every split ratio in tree order.
    pub fn ratios(&self) -> Vec<f32> {
        let mut ratios = Vec::new();
        self.collect_ratios(&mut ratios);
        ratios
    }

    fn collect_ratios(&self, ratios: &mut Vec<f32>) {
        if let Self::Split {
            ratio,
            first,
            second,
            ..
        } = self
        {
            ratios.push(*ratio);
            first.collect_ratios(ratios);
            second.collect_ratios(ratios);
        }
    }

    /// The split boundaries with their axis and the leaves they separate.
    pub fn boundaries(
        &self,
        viewport: [f32; 4],
        gap: f32,
    ) -> Vec<(SplitAxis, [f32; 4], LeafId, LeafId)> {
        let mut boundaries = Vec::new();
        self.collect_boundaries(viewport, gap, &mut boundaries);
        boundaries
    }

    fn collect_boundaries(
        &self,
        rect: [f32; 4],
        gap: f32,
        boundaries: &mut Vec<(SplitAxis, [f32; 4], LeafId, LeafId)>,
    ) {
        let Self::Split {
            axis,
            ratio,
            first,
            second,
        } = self
        else {
            return;
        };
        let ratio = ratio.clamp(0.05, 0.95);
        let [x, y, width, height] = rect;
        let first_leaf = first.leaves().first().copied().unwrap_or(0);
        let second_leaf = second.leaves().first().copied().unwrap_or(0);
        match axis {
            SplitAxis::Horizontal => {
                let first_width = ((width - gap) * ratio).max(0.0);
                let second_width = (width - gap - first_width).max(0.0);
                boundaries.push((
                    *axis,
                    [x + first_width, y, gap, height],
                    first_leaf,
                    second_leaf,
                ));
                first.collect_boundaries([x, y, first_width, height], gap, boundaries);
                second.collect_boundaries(
                    [x + first_width + gap, y, second_width, height],
                    gap,
                    boundaries,
                );
            }
            SplitAxis::Vertical => {
                let first_height = ((height - gap) * ratio).max(0.0);
                let second_height = (height - gap - first_height).max(0.0);
                boundaries.push((
                    *axis,
                    [x, y + first_height, width, gap],
                    first_leaf,
                    second_leaf,
                ));
                first.collect_boundaries([x, y, width, first_height], gap, boundaries);
                second.collect_boundaries(
                    [x, y + first_height + gap, width, second_height],
                    gap,
                    boundaries,
                );
            }
        }
    }

    fn collect_dividers(&self, rect: [f32; 4], gap: f32, dividers: &mut Vec<[f32; 4]>) {
        let Self::Split {
            axis,
            ratio,
            first,
            second,
        } = self
        else {
            return;
        };
        let ratio = ratio.clamp(0.05, 0.95);
        let [x, y, width, height] = rect;
        match axis {
            SplitAxis::Horizontal => {
                let first_width = ((width - gap) * ratio).max(0.0);
                let second_width = (width - gap - first_width).max(0.0);
                let first_rect = [x, y, first_width, height];
                let second_rect = [x + first_width + gap, y, second_width, height];
                dividers.push([x + first_width, y, gap, height]);
                first.collect_dividers(first_rect, gap, dividers);
                second.collect_dividers(second_rect, gap, dividers);
            }
            SplitAxis::Vertical => {
                let first_height = ((height - gap) * ratio).max(0.0);
                let second_height = (height - gap - first_height).max(0.0);
                let first_rect = [x, y, width, first_height];
                let second_rect = [x, y + first_height + gap, width, second_height];
                dividers.push([x, y + first_height, width, gap]);
                first.collect_dividers(first_rect, gap, dividers);
                second.collect_dividers(second_rect, gap, dividers);
            }
        }
    }

    fn collect_rects(&self, rect: [f32; 4], gap: f32, rects: &mut BTreeMap<LeafId, [f32; 4]>) {
        match self {
            Self::Leaf(leaf) => {
                rects.insert(*leaf, rect);
            }
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let ratio = ratio.clamp(0.05, 0.95);
                let [x, y, width, height] = rect;
                match axis {
                    SplitAxis::Horizontal => {
                        let first_width = ((width - gap) * ratio).max(0.0);
                        let second_width = (width - gap - first_width).max(0.0);
                        first.collect_rects([x, y, first_width, height], gap, rects);
                        second.collect_rects(
                            [x + first_width + gap, y, second_width, height],
                            gap,
                            rects,
                        );
                    }
                    SplitAxis::Vertical => {
                        let first_height = ((height - gap) * ratio).max(0.0);
                        let second_height = (height - gap - first_height).max(0.0);
                        first.collect_rects([x, y, width, first_height], gap, rects);
                        second.collect_rects(
                            [x, y + first_height + gap, width, second_height],
                            gap,
                            rects,
                        );
                    }
                }
            }
        }
    }
}

struct SplitDivision {
    first_rect: [f32; 4],
    second_rect: [f32; 4],
    divider_rect: [f32; 4],
    available: f32,
    effective_ratio: f32,
    min_ratio: f32,
    max_ratio: f32,
}

pub(super) fn sanitize_rect([x, y, width, height]: [f32; 4]) -> [f32; 4] {
    let clean = |value: f32| if value.is_finite() { value } else { 0.0 };
    [
        clean(x),
        clean(y),
        clean(width).max(0.0),
        clean(height).max(0.0),
    ]
}

fn divide_split(
    axis: SplitAxis,
    ratio: f32,
    rect: [f32; 4],
    gap: f32,
    first_min: (f32, f32),
    second_min: (f32, f32),
) -> SplitDivision {
    let clamped_ratio = ratio.clamp(0.05, 0.95);
    let [x, y, width, height] = rect;
    let (extent, first_floor, second_floor) = match axis {
        SplitAxis::Horizontal => (width, first_min.0.max(0.0), second_min.0.max(0.0)),
        SplitAxis::Vertical => (height, first_min.1.max(0.0), second_min.1.max(0.0)),
    };
    let available = (extent - gap).max(0.0);
    let raw = available * clamped_ratio;
    let (first_span, min_ratio, max_ratio) =
        if available > 0.0 && first_floor + second_floor <= available + 0.01 {
            let max_span = (available - second_floor).max(first_floor);
            let span = raw.clamp(first_floor, max_span);
            let min_r = (first_floor / available).clamp(0.05, 0.95);
            let max_r = ((available - second_floor) / available).clamp(min_r, 0.95);
            (span, min_r, max_r)
        } else {
            (raw.clamp(0.0, available), 0.05, 0.95)
        };
    let second_span = (available - first_span).max(0.0);
    let effective_ratio = if available > 0.0 {
        (first_span / available).clamp(0.05, 0.95)
    } else {
        clamped_ratio
    };
    let (first_rect, second_rect, divider_rect) = match axis {
        SplitAxis::Horizontal => (
            [x, y, first_span, height],
            [x + first_span + gap, y, second_span, height],
            [x + first_span, y, gap.min(width), height],
        ),
        SplitAxis::Vertical => (
            [x, y, width, first_span],
            [x, y + first_span + gap, width, second_span],
            [x, y + first_span, width, gap.min(height)],
        ),
    };
    SplitDivision {
        first_rect,
        second_rect,
        divider_rect,
        available,
        effective_ratio,
        min_ratio,
        max_ratio,
    }
}
