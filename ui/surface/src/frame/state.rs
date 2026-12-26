//! The frame state machine: tiling tree, panes, instances, drawer, close
//! custody, guards and drag. It names no feature.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    error::Error,
    fmt::{Display, Formatter},
    rc::Rc,
};

use morino_api::WorkspaceKey;
use morino_i18n::message::UiText;
use morino_ui_kit::{design::FeedbackLevel, style::StatusLight};
use nsh_core::prelude::{Memo, Signal, Stored, computed, signal, stored};
use serde::{Deserialize, Serialize};

use crate::{
    frame::{
        activity::{WorkspaceStatusRollup, combine_status},
        arbitration::{EscapeAction, EscapeSignals, escape, navigation_blocked},
        close::{CloseDecision, CloseKind, ClosePrompt, ClosePromptItem},
        closing::{CloseOutcome, CloseQueue},
        drag::{DragCoordinator, SplitEdge},
        drawer::DrawerStage,
        persistence::MAX_PERSISTED_LABEL_BYTES,
        projection::{Boundary, Rect},
        stage::{ResourceStagePlacement, StageId, StageState},
    },
    plugin::{
        AddMenuEntry, ContentFocus, DaemonBridge, DemandLedger, DragPolicy, EventBus,
        GuardArbitrator, HostBridge, HostCommand, HostDependencies, HostSnapshot, InstanceKey,
        LifecycleEvent, ModalRequest, MorinoPlugin, NativeHost, OpenPanelSummary,
        PaneSizeConstraints, PanelDescriptor, PanelInstance, PanelProvider, PlacementHint,
        PluginRegistry, RegistryError, RequestBus, ResourceKey, SearchEntry, ServiceContainer,
        SurfaceSlot, WindowFocusHook, WorkerRegistry,
    },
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

/// One tiling leaf's tabs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaneState {
    pub items: Vec<ResourceKey>,
    pub selected: Option<ResourceKey>,
}

impl PaneState {
    pub fn select(&mut self, resource: &ResourceKey) -> bool {
        if self.items.contains(resource) {
            self.selected = Some(resource.clone());
            true
        } else {
            false
        }
    }

    pub fn remove(&mut self, resource: &ResourceKey) -> bool {
        let Some(index) = self.items.iter().position(|item| item == resource) else {
            return false;
        };
        self.items.remove(index);
        if self.selected.as_ref() == Some(resource) {
            self.selected = self.items.get(index).or_else(|| self.items.last()).cloned();
        }
        true
    }

    pub fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.items.iter().position(|item| item == selected)
    }
}

/// One live panel.
pub struct Instance {
    pub key: InstanceKey,
    pub leaf: LeafId,
    pub slot: SurfaceSlot,
    pub kind: &'static str,
    pub merge: Option<String>,
    pub drag_policy: DragPolicy,
    pub close_weight: i32,
    pub instance: Box<dyn PanelInstance>,
    /// Monotonic activation sequence for MRU focus fallback.
    pub last_active_seq: u64,
    /// Facts at the last lifecycle dispatch, to emit only transitions.
    pub last_facts: InstanceFacts,
}

/// The drawer's own state, independent of what draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawerState {
    pub active: Option<&'static str>,
    /// Last opened drawer id so toggling closed -> open returns to the same tab
    /// instead of always resetting to the first registered drawer.
    pub last_active: Option<&'static str>,
    pub docked_open: bool,
    pub overlay_open: bool,
    /// True while a slide-out close transition is playing before drawer
    /// instances are disposed.
    pub closing: bool,
    pub width: Option<f32>,
    /// Transition reveal, 0..=1.
    pub reveal: f32,
    /// Monotonic sequence incremented on every open/close transition to fence timers.
    pub close_seq: u64,
}

impl Default for DrawerState {
    fn default() -> Self {
        Self {
            active: None,
            last_active: None,
            docked_open: false,
            overlay_open: false,
            closing: false,
            width: None,
            reveal: 1.0,
            close_seq: 0,
        }
    }
}

impl DrawerState {
    pub fn is_visible(&self) -> bool {
        self.active.is_some() && !self.closing && (self.docked_open || self.overlay_open)
    }
}

/// Client-owned collaborators the frame shares with every instance.
#[derive(Clone, Default)]
pub struct FrameServices {
    pub daemon: DaemonBridge,
    pub native: NativeHost,
    pub workers: Rc<RefCell<WorkerRegistry>>,
    pub events: EventBus,
    pub requests: RequestBus,
    pub guards: GuardArbitrator,
    pub demands: DemandLedger,
    pub command_wake: Option<Rc<dyn Fn()>>,
    pub services: ServiceContainer,
}

/// Why a frame operation was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    UnknownKind(&'static str),
    UnknownDrawer(&'static str),
    UnknownLeaf(LeafId),
    UnknownPanel(ResourceKey),
    SlotMismatch {
        kind: &'static str,
        expected: SurfaceSlot,
        actual: SurfaceSlot,
    },
    DrawerMissing(&'static str),
    FixedPanel,
}

impl Display for FrameError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownKind(kind) => write!(formatter, "no provider for kind: {kind}"),
            Self::UnknownDrawer(drawer) => write!(formatter, "no drawer: {drawer}"),
            Self::UnknownLeaf(leaf) => write!(formatter, "no leaf: {leaf}"),
            Self::UnknownPanel(resource) => write!(formatter, "no instance: {resource}"),
            Self::SlotMismatch {
                kind,
                expected,
                actual,
            } => write!(formatter, "panel {kind} is in {actual:?}, not {expected:?}"),
            Self::DrawerMissing(kind) => write!(formatter, "drawer panel has no spec: {kind}"),
            Self::FixedPanel => write!(formatter, "panel is fixed in place"),
        }
    }
}

impl Error for FrameError {}

#[derive(Clone, Debug)]
struct QueuedCommand {
    source: Option<InstanceKey>,
    command: HostCommand,
}

/// What one instance may observe about its own placement.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstanceFacts {
    pub visible: bool,
    pub focused: bool,
    pub bounds: Option<[f32; 4]>,
    pub maximized: bool,
    pub header_visible: bool,
    pub clip_scope: Option<[f32; 4]>,
    pub leaf: Option<LeafId>,
    /// The resource selected in the active leaf at this projection.
    pub active_resource: Option<ResourceKey>,
    /// Every tiled resource and its leaf.
    pub placements: Vec<(ResourceKey, LeafId)>,
    /// Every tiling leaf id.
    pub leaves: Vec<LeafId>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct FrameProjectionFacts {
    active_resource: Option<ResourceKey>,
    placements: Vec<(ResourceKey, LeafId)>,
    leaves: Vec<LeafId>,
    visible_resources: Vec<ResourceKey>,
    tucked_resources: Vec<ResourceKey>,
    stage_placements: Vec<ResourceStagePlacement>,
    maximized: bool,
}

/// The Workspace Frame state.
pub struct FrameState {
    registry: PluginRegistry,
    snapshot: HostSnapshot,
    persisted_labels: BTreeMap<ResourceKey, String>,
    services: FrameServices,
    viewport: [f32; 4],
    commands: Rc<RefCell<Vec<QueuedCommand>>>,
    facts: Rc<RefCell<BTreeMap<InstanceKey, InstanceFacts>>>,
    frame_facts: Rc<RefCell<FrameProjectionFacts>>,
    open_panels: Rc<RefCell<HashMap<ResourceKey, OpenPanelSummary>>>,
    facts_counter: u64,
    activation_seq: u64,
    facts_version: Stored<Signal<u64>>,
    stages: Vec<StageState>,
    active_stage: StageId,
    next_stage: StageId,
    next_leaf: LeafId,
    instances: BTreeMap<InstanceKey, Instance>,
    main_page: Option<InstanceKey>,
    drawer: DrawerState,
    /// While mobile, retain only the desktop preference for the current workspace.
    pub(crate) desktop_drawer_visible: Option<bool>,
    layout_generation: u64,
    close_queue: CloseQueue,
    close_errors: Vec<(InstanceKey, String)>,
    toasts: Vec<(UiText, FeedbackLevel)>,
    modals: Vec<ModalRequest>,
    reconnect_requested: bool,
    pending_workspace: Option<String>,
    drag: DragCoordinator,
    focus_hook: Option<Rc<dyn WindowFocusHook>>,
}

impl FrameState {
    pub fn new(
        registry: PluginRegistry,
        snapshot: HostSnapshot,
        services: FrameServices,
        viewport: [f32; 4],
    ) -> Self {
        let mut frame = Self {
            registry,
            snapshot,
            persisted_labels: BTreeMap::new(),
            services,
            viewport,
            commands: Rc::new(RefCell::new(Vec::new())),
            facts: Rc::new(RefCell::new(BTreeMap::new())),
            frame_facts: Rc::new(RefCell::new(FrameProjectionFacts::default())),
            open_panels: Rc::new(RefCell::new(HashMap::new())),
            facts_counter: 0,
            activation_seq: 0,
            facts_version: stored(signal(0)),
            stages: vec![StageState::single(0, 0)],
            active_stage: 0,
            next_stage: 1,
            next_leaf: 1,
            instances: BTreeMap::new(),
            main_page: None,
            drawer: DrawerState::default(),
            desktop_drawer_visible: None,
            layout_generation: 0,
            close_queue: CloseQueue::new(),
            close_errors: Vec::new(),
            toasts: Vec::new(),
            modals: Vec::new(),
            reconnect_requested: false,
            pending_workspace: None,
            drag: DragCoordinator::default(),
            focus_hook: None,
        };
        let host = frame.host_bridge();
        frame.registry.notify_frame_ready(host);
        frame
    }

    pub fn registry(&self) -> &PluginRegistry {
        &self.registry
    }

    /// Install one plugin after the frame exists; later opens see it.
    pub fn install(&mut self, plugin: &dyn MorinoPlugin) -> Result<(), RegistryError> {
        self.registry.install(plugin)
    }

    /// Register one provider directly, for a composition root that owns the
    /// provider but not a plugin wrapper.
    pub fn register_provider(
        &mut self,
        provider: Rc<dyn PanelProvider>,
    ) -> Result<(), RegistryError> {
        self.registry.register_provider(provider)
    }

    pub fn snapshot(&self) -> &HostSnapshot {
        &self.snapshot
    }

    pub fn services(&self) -> &FrameServices {
        &self.services
    }

    pub fn guards(&self) -> &GuardArbitrator {
        &self.services.guards
    }

    pub fn events(&self) -> &EventBus {
        &self.services.events
    }

    pub fn requests(&self) -> &RequestBus {
        &self.services.requests
    }

    pub fn demands(&self) -> &DemandLedger {
        &self.services.demands
    }

    pub fn viewport(&self) -> [f32; 4] {
        self.viewport
    }

    pub fn set_viewport(&mut self, viewport: [f32; 4]) {
        self.viewport = viewport;
        self.sync_facts();
    }

    fn stage_index(&self, id: StageId) -> Option<usize> {
        self.stages.iter().position(|s| s.id == id)
    }

    fn stage_index_for_leaf(&self, leaf: LeafId) -> Option<usize> {
        self.stages.iter().position(|s| s.contains_leaf(leaf))
    }

    fn current_stage(&self) -> &StageState {
        let idx = self.stage_index(self.active_stage).unwrap_or(0);
        &self.stages[idx]
    }

    fn current_stage_mut(&mut self) -> &mut StageState {
        let idx = self.stage_index(self.active_stage).unwrap_or(0);
        &mut self.stages[idx]
    }

    pub fn stages(&self) -> &[StageState] {
        &self.stages
    }

    pub fn active_stage(&self) -> StageId {
        self.active_stage
    }

    pub fn stage(&self, id: StageId) -> Option<&StageState> {
        self.stages.iter().find(|s| s.id == id)
    }

    pub fn stage_for_leaf(&self, leaf: LeafId) -> Option<StageId> {
        self.stages
            .iter()
            .find(|s| s.contains_leaf(leaf))
            .map(|s| s.id)
    }

    pub fn tiling(&self) -> &TilingNode {
        &self.current_stage().tiling
    }

    pub fn panes(&self) -> &BTreeMap<LeafId, PaneState> {
        &self.current_stage().panes
    }

    pub fn pane(&self, leaf: LeafId) -> Option<&PaneState> {
        self.stages.iter().find_map(|s| s.panes.get(&leaf))
    }

    fn pane_mut(&mut self, leaf: LeafId) -> Option<&mut PaneState> {
        self.stages.iter_mut().find_map(|s| s.panes.get_mut(&leaf))
    }

    pub fn active_leaf(&self) -> LeafId {
        self.current_stage().active_leaf
    }

    /// Return the reactive tab title (and initial fallback string) for the
    /// active open tab, or the first open tab in stage order when the active
    /// leaf is empty.
    pub fn active_tab_title_memo(&self) -> Option<(Option<Memo<String>>, String)> {
        let stage = self.current_stage();
        let resource = stage
            .panes
            .get(&stage.active_leaf)
            .and_then(|pane| pane.selected.as_ref().or_else(|| pane.items.first()))
            .or_else(|| {
                self.stages.iter().find_map(|s| {
                    s.leaf_order().into_iter().find_map(|leaf| {
                        let pane = s.panes.get(&leaf)?;
                        pane.selected.as_ref().or_else(|| pane.items.first())
                    })
                })
            })?;
        let pres = self
            .instance_for_resource(resource)
            .and_then(|inst| inst.instance.tab_presentation());
        let fallback = pres
            .as_ref()
            .map(|p| p.title.get_untracked())
            .unwrap_or_else(|| resource.key.clone());
        Some((pres.map(|p| p.title), fallback))
    }

    pub fn maximized_leaf(&self) -> Option<LeafId> {
        self.current_stage().maximized_leaf
    }

    pub fn layout_generation(&self) -> u64 {
        self.layout_generation
    }

    /// Mobile drawers are transient. Returning to desktop restores its saved visibility.
    pub fn set_mobile_drawer_layout(&mut self, mobile: bool) {
        if self.desktop_drawer_visible.is_some() == mobile {
            return;
        }
        let reopen = if mobile {
            self.desktop_drawer_visible = Some(self.drawer.is_visible());
            false
        } else {
            self.desktop_drawer_visible.take().unwrap_or(false)
        };
        if self.drawer.is_visible() || self.drawer.closing {
            self.close_drawer();
        }
        if reopen && let Some(id) = self.drawer.last_active {
            let _ = self.show_drawer(id);
        }
    }

    pub fn drawer(&self) -> &DrawerState {
        &self.drawer
    }

    pub fn drawer_close_seq(&self) -> u64 {
        self.drawer.close_seq
    }

    pub fn drawer_mut(&mut self) -> &mut DrawerState {
        &mut self.drawer
    }

    pub fn main_page(&self) -> Option<&InstanceKey> {
        self.main_page.as_ref()
    }

    /// Whether the active main page declares that it occludes native panels.
    pub fn main_page_occludes_native(&self) -> bool {
        self.main_page
            .as_ref()
            .and_then(|key| self.registry.descriptor(key.resource.kind))
            .is_some_and(|descriptor| descriptor.occludes_native)
    }

    /// Collect shell-level overlays declared by installed panel providers.
    pub fn mount_shell_overlays(&self) -> Vec<nsh_core::prelude::AnyElement> {
        let host = self.host_bridge();
        self.registry
            .providers()
            .filter_map(|provider| provider.mount_shell_overlay(host.clone()))
            .collect()
    }

    pub fn close_queue(&self) -> &CloseQueue {
        &self.close_queue
    }

    pub fn take_close_errors(&mut self) -> Vec<(InstanceKey, String)> {
        std::mem::take(&mut self.close_errors)
    }

    pub fn close_errors(&self) -> &[(InstanceKey, String)] {
        &self.close_errors
    }

    pub fn drag(&self) -> &DragCoordinator {
        &self.drag
    }

    pub fn drag_mut(&mut self) -> &mut DragCoordinator {
        &mut self.drag
    }

    /// Begin dragging one instance; its identity is the drag's identity.
    pub fn begin_drag(&mut self, key: &InstanceKey) -> Result<(), FrameError> {
        let (leaf, policy) = self
            .instances
            .get(key)
            .map(|instance| (instance.leaf, instance.drag_policy))
            .ok_or_else(|| FrameError::UnknownPanel(key.resource.clone()))?;
        if policy == DragPolicy::Fixed {
            return Err(FrameError::FixedPanel);
        }
        let stage_id = self
            .stage_for_leaf(leaf)
            .ok_or(FrameError::UnknownLeaf(leaf))?;
        let single_pane_source_stage = self.stage(stage_id).is_some_and(|stage| !stage.is_split());
        let stage = self.stage_geometry();
        let viewport = stage.tiling_viewport;
        let base_tiling = match stage.single_pane.leaf() {
            Some(only) => TilingNode::Leaf(only),
            None => self.tiling().clone(),
        };
        let base_rects = stage.leaf_rects;
        let single_tab_source = self.pane(leaf).is_some_and(|pane| pane.items.len() <= 1);
        self.drag.begin(
            key.clone(),
            stage_id,
            leaf,
            viewport,
            base_tiling,
            base_rects,
            single_tab_source,
            single_pane_source_stage,
        );
        self.sync_facts();
        Ok(())
    }

    pub fn cancel_drag(&mut self) {
        self.drag.cancel();
        self.sync_facts();
    }

    /// Resolve the pointer against the frozen drag tiling.
    pub fn update_drag(&mut self, pointer: [f32; 2]) {
        if self.drag.update(pointer) {
            self.sync_facts();
        }
    }

    /// Apply the drop; the instance key is unchanged.
    pub fn finish_drag(&mut self) -> Result<bool, FrameError> {
        let mut drag = std::mem::take(&mut self.drag);
        let result = drag.finish(self);
        self.drag = drag;
        self.sync_facts();
        result
    }

    pub fn instances(&self) -> impl Iterator<Item = &Instance> {
        self.instances.values()
    }

    pub fn instance(&self, key: &InstanceKey) -> Option<&Instance> {
        self.instances.get(key)
    }

    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// Aggregates `tab_status` across mounted tiling instances in the active workspace.
    /// Returns `None` when no mounted tiling tab reports a status.
    pub fn active_workspace_tab_status(&self) -> Option<(WorkspaceKey, StatusLight)> {
        let raw = self.snapshot.workspace_id.get()?;
        let workspace: WorkspaceKey = serde_json::from_str(&raw).ok()?;
        let mut found = false;
        let mut strongest = StatusLight::Normal;
        for instance in self.instances.values() {
            if instance.slot != SurfaceSlot::Tiling
                || instance.key.workspace_scope.as_deref() != Some(raw.as_str())
            {
                continue;
            }
            if let Some(memo) = instance.instance.tab_status() {
                found = true;
                strongest = combine_status(strongest, memo.get());
            }
        }
        found.then_some((workspace, strongest))
    }

    /// Combines the active frame's tab rollup with background provider statuses.
    pub fn workspace_statuses(&self) -> WorkspaceStatusRollup {
        let active = self.active_workspace_tab_status();
        let mut background = HashMap::new();
        for provider in self.registry.providers() {
            for (workspace, status) in provider.workspace_statuses() {
                if status == StatusLight::Normal {
                    continue;
                }
                background
                    .entry(workspace)
                    .and_modify(|existing| *existing = combine_status(*existing, status))
                    .or_insert(status);
            }
        }
        WorkspaceStatusRollup { active, background }
    }

    /// Mounts the live provider view for an already open resource instance.
    pub fn mount_resource(&self, resource: &ResourceKey) -> Option<nsh_core::prelude::AnyElement> {
        let key = self.instance_for_resource(resource)?.key.clone();
        let instance = self.instance(&key)?;
        Some(instance.instance.mount())
    }

    /// Mounts an open resource instance, wrapping tiling panels in the shared
    /// focus boundary so `PanelFocus` and native focus listeners match
    /// `WorkspaceFrame`.
    pub fn mount_resource_in_boundary(
        frame: &std::rc::Rc<std::cell::RefCell<super::WorkspaceFrame>>,
        resource: &ResourceKey,
    ) -> Option<nsh_core::prelude::AnyElement> {
        let (slot, sink, guards, snapshot) = {
            let borrowed = frame.borrow();
            let state = borrowed.state();
            let instance = state.instance_for_resource(resource)?;
            (
                instance.slot,
                state.command_sink(),
                state.guards().clone(),
                state.snapshot_for(&instance.key),
            )
        };
        if slot != crate::plugin::SurfaceSlot::Tiling {
            let borrowed = frame.borrow();
            return borrowed.state().mount_resource(resource);
        }
        let mount_frame = std::rc::Rc::clone(frame);
        let mount_resource = resource.clone();
        Some(super::focus::boundary(
            resource.clone(),
            sink,
            guards,
            snapshot,
            || true,
            move || {
                let borrowed = mount_frame.borrow();
                borrowed
                    .state()
                    .mount_resource(&mount_resource)
                    .unwrap_or_else(|| {
                        nsh_core::prelude::IntoElement::into_element(nsh_core::prelude::view())
                    })
            },
        ))
    }

    pub fn mount_navigation_for(
        &self,
        resource: &ResourceKey,
        on_select: std::rc::Rc<dyn Fn()>,
    ) -> Option<nsh_core::prelude::AnyElement> {
        let key = self.instance_for_resource(resource)?.key.clone();
        let instance = self.instance(&key)?;
        instance.instance.mount_navigation(on_select)
    }

    pub fn instance_for_resource(&self, resource: &ResourceKey) -> Option<&Instance> {
        self.instances
            .values()
            .find(|instance| &instance.key.resource == resource)
    }

    pub fn instance_key(&self, resource: &ResourceKey) -> InstanceKey {
        InstanceKey::new(self.snapshot.workspace_id.get(), resource.clone())
    }

    /// Minimum `(width, height)` requested by the visible content in `leaf`.
    pub fn leaf_min_size(&self, leaf: LeafId) -> (f32, f32) {
        let fallback = PaneSizeConstraints::default();
        let resource = self
            .pane(leaf)
            .and_then(|pane| pane.selected.as_ref().or_else(|| pane.items.first()));
        let Some(resource) = resource else {
            return (fallback.min_width, fallback.min_height);
        };
        self.registry.descriptor(resource.kind).map_or(
            (fallback.min_width, fallback.min_height),
            |descriptor| {
                (
                    descriptor.min_size.min_width,
                    descriptor.min_size.min_height,
                )
            },
        )
    }

    /// Compute the full stage layout projection (drawer mode/width, folded
    /// single-pane decision, clamped leaf rects, and dividers) from one pass.
    pub fn stage_geometry(&self) -> StageGeometry {
        let viewport = sanitize_rect(self.viewport);
        let compact = self.snapshot.compact.get();
        let window_single_pane = self.snapshot.single_pane.get();
        let current = self.current_stage();
        let active_leaf = current.active_leaf;
        let full_min = current
            .tiling
            .min_size(DIVIDER_GAP, &|leaf| self.leaf_min_size(leaf));
        let maximized_leaf = current
            .maximized_leaf
            .filter(|leaf| current.tiling.contains(*leaf));
        let visible_tree_min = if let Some(leaf) = maximized_leaf {
            self.leaf_min_size(leaf)
        } else if window_single_pane {
            self.leaf_min_size(active_leaf)
        } else {
            full_min
        };
        let drawer = DrawerStage::build_with_tree_min(
            &self.registry,
            &self.drawer,
            viewport[2],
            visible_tree_min.0,
            compact,
            maximized_leaf.is_some(),
        );
        let tiling_viewport = [
            viewport[0],
            viewport[1],
            (viewport[2] - drawer.occupied_width()).max(0.0),
            viewport[3],
        ];
        let single_pane = if let Some(leaf) = maximized_leaf {
            SinglePaneReason::Maximized(leaf)
        } else if current.panes.len() > 1
            && (window_single_pane
                || (tiling_viewport[2] > 0.0
                    && tiling_viewport[3] > 0.0
                    && (tiling_viewport[2] + 0.01 < full_min.0
                        || tiling_viewport[3] + 0.01 < full_min.1)))
        {
            SinglePaneReason::NarrowViewport(active_leaf)
        } else {
            SinglePaneReason::None
        };
        let (leaf_rects, split_handles, boundaries) = match single_pane.leaf() {
            Some(only) => (
                BTreeMap::from([(only, tiling_viewport)]),
                Vec::new(),
                Vec::new(),
            ),
            None => current
                .tiling
                .project_clamped(tiling_viewport, DIVIDER_GAP, &|leaf| {
                    self.leaf_min_size(leaf)
                }),
        };
        StageGeometry {
            viewport,
            tiling_viewport,
            tree_min_size: full_min,
            drawer,
            single_pane,
            leaf_rects,
            split_handles,
            boundaries,
        }
    }

    pub fn single_pane_reason(&self) -> SinglePaneReason {
        self.stage_geometry().single_pane
    }

    pub fn leaf_rects(&self) -> BTreeMap<LeafId, [f32; 4]> {
        self.stage_geometry().leaf_rects
    }

    pub fn leaf_rect(&self, leaf: LeafId) -> Option<[f32; 4]> {
        self.leaf_rects().get(&leaf).copied()
    }

    /// Leaf rects including any active non-destructive live drag-parting preview.
    pub fn projected_leaf_rects(&self) -> BTreeMap<LeafId, [f32; 4]> {
        self.drag
            .live_preview()
            .map(|preview| preview.leaf_rects.clone())
            .unwrap_or_else(|| self.leaf_rects())
    }

    /// Source leaf currently hidden under an active floating drag preview.
    pub fn drag_hidden_leaf(&self) -> Option<LeafId> {
        self.drag
            .state()
            .filter(|state| state.preview.as_ref().is_some_and(|p| p.hide_source_leaf))
            .map(|state| state.source_leaf)
    }

    pub fn is_leaf_visible(&self, leaf: LeafId) -> bool {
        self.single_pane_reason()
            .leaf()
            .is_none_or(|only| only == leaf)
    }

    /// Divider hit rects for the current tiling; none when folded to a single pane.
    pub fn dividers(&self) -> Vec<[f32; 4]> {
        self.split_handles()
            .into_iter()
            .map(|handle| handle.rect)
            .collect()
    }

    /// Interactive split handles for the current tiling; none when folded to a single pane.
    pub fn split_handles(&self) -> Vec<SplitHandle> {
        self.stage_geometry().split_handles
    }

    /// Launchable primary resources supplied by registered tiling providers.
    pub fn tiling_launch_items(&self) -> Vec<(PanelDescriptor, ResourceKey)> {
        self.registry
            .providers()
            .filter_map(|provider| {
                let descriptor = provider.descriptor();
                (descriptor.slot == SurfaceSlot::Tiling)
                    .then(|| provider.primary_resource().map(|res| (descriptor, res)))
                    .flatten()
            })
            .collect()
    }

    /// Extensible `+` menu entries contributed by all registered providers,
    /// grouped by section and sorted by `(section, order)`.
    pub fn add_menu_entries(&self) -> Vec<(&'static str, AddMenuEntry)> {
        let host = self.host_bridge();
        let mut entries: Vec<(&'static str, AddMenuEntry)> = self
            .registry
            .providers()
            .flat_map(|provider| {
                let kind = provider.descriptor().kind;
                provider
                    .add_menu_entries(&host)
                    .into_iter()
                    .map(move |entry| (kind, entry))
            })
            .collect();
        entries.sort_by_key(|(_, entry)| (entry.section, entry.order));
        entries
    }

    /// Resize one split; returns false for an unknown index.
    pub fn set_split_ratio(&mut self, index: usize, ratio: f32) -> bool {
        if self.current_stage_mut().tiling.set_ratio(index, ratio) {
            self.sync_facts();
            true
        } else {
            false
        }
    }

    /// Flip `Horizontal <-> Vertical` on one split; returns false for an unknown index.
    pub fn flip_split_axis(&mut self, index: usize) -> bool {
        if self.current_stage_mut().tiling.flip_split(index) {
            self.sync_facts();
            true
        } else {
            false
        }
    }

    /// Swap the two children of one split; returns false for an unknown index.
    pub fn swap_split_children(&mut self, index: usize) -> bool {
        if self.current_stage_mut().tiling.swap_split_children(index) {
            self.sync_facts();
            true
        } else {
            false
        }
    }

    /// Reset all split ratios to 50/50.
    pub fn equalize_splits(&mut self) {
        self.current_stage_mut().tiling.equalize_all();
        self.sync_facts();
    }

    pub fn drawer_stage(&self) -> DrawerStage {
        self.stage_geometry().drawer
    }

    pub fn escape(&self, signals: EscapeSignals) -> EscapeAction {
        escape(&self.services.guards, signals)
    }

    pub fn navigation_blocked(&self) -> bool {
        navigation_blocked(&self.services.guards)
    }

    /// Recompute per-instance visibility, focus and bounds. The snapshot
    /// memos read this map through a version signal, so plugins see their own
    /// placement without touching frame state.
    pub fn sync_facts(&mut self) {
        let stage = self.stage_geometry();
        let rects = self
            .drag
            .live_preview()
            .map(|preview| preview.leaf_rects.clone())
            .unwrap_or_else(|| stage.leaf_rects.clone());
        let hidden_leaf = self.drag_hidden_leaf();
        let active_stage_id = self.active_stage;
        let active = self.current_stage().active_leaf;
        let maximized = matches!(stage.single_pane, SinglePaneReason::Maximized(_));
        let compact = self.snapshot.compact.get();
        let visible_leaf = stage.single_pane.leaf();
        let active_resource = self
            .current_stage()
            .panes
            .get(&active)
            .and_then(|pane| pane.selected.clone());
        let previous_active = self.frame_facts.borrow().active_resource.clone();
        if let Some(res) = &active_resource
            && let Some(key) = self
                .instance_for_resource(res)
                .map(|instance| instance.key.clone())
            && let Some(instance) = self.instances.get_mut(&key)
            && (previous_active.as_ref() != Some(res) || instance.last_active_seq == 0)
        {
            self.activation_seq = self.activation_seq.saturating_add(1);
            instance.last_active_seq = self.activation_seq;
        }
        let current = self.current_stage();
        let mut placements: Vec<(ResourceKey, LeafId)> = Vec::new();
        let mut stage_placements: Vec<ResourceStagePlacement> = Vec::new();
        for (stage_index, stage_entry) in self.stages.iter().enumerate() {
            let is_active_stage = stage_entry.id == active_stage_id;
            let in_split_group = stage_entry.is_split();
            let tucked_survivor = is_active_stage
                .then_some(stage.single_pane.leaf())
                .flatten();
            for leaf in stage_entry.leaf_order() {
                let Some(pane) = stage_entry.panes.get(&leaf) else {
                    continue;
                };
                let tucked = tucked_survivor.is_some_and(|survivor| survivor != leaf);
                let slot = stage_entry.spatial_slot(leaf);
                for item in &pane.items {
                    let listed_in_sidebar = self
                        .registry
                        .descriptor(item.kind)
                        .is_some_and(|descriptor| descriptor.listed_in_sidebar);
                    placements.push((item.clone(), leaf));
                    stage_placements.push(ResourceStagePlacement {
                        resource: item.clone(),
                        stage_id: stage_entry.id,
                        stage_index,
                        leaf,
                        active_stage: is_active_stage,
                        in_split_group,
                        tucked,
                        listed_in_sidebar,
                        slot,
                    });
                }
            }
        }
        let leaves: Vec<LeafId> = current.panes.keys().copied().collect();
        let mut facts = BTreeMap::new();
        for instance in self.instances.values() {
            let in_active_stage = self.stage_for_leaf(instance.leaf) == Some(active_stage_id);
            let selected = self
                .pane(instance.leaf)
                .and_then(|pane| pane.selected.as_ref())
                == Some(&instance.key.resource);
            let visible = match instance.slot {
                SurfaceSlot::Tiling => {
                    in_active_stage
                        && self.main_page.is_none()
                        && selected
                        && visible_leaf.is_none_or(|only| only == instance.leaf)
                        && hidden_leaf != Some(instance.leaf)
                }
                SurfaceSlot::MainPage => self.main_page.as_ref() == Some(&instance.key),
                SurfaceSlot::RightDrawer => {
                    self.main_page.is_none()
                        && self.drawer.active == Some(instance.kind)
                        && stage.drawer.is_mounted()
                }
            };
            let bounds = visible
                .then(|| rects.get(&instance.leaf).copied())
                .flatten();
            let focused = match instance.slot {
                SurfaceSlot::MainPage => visible,
                SurfaceSlot::RightDrawer => {
                    visible && !self.drawer.closing && instance.leaf == active
                }
                _ => visible && instance.leaf == active,
            };
            facts.insert(
                instance.key.clone(),
                InstanceFacts {
                    visible,
                    focused,
                    bounds,
                    maximized,
                    header_visible: !(compact
                        && instance
                            .instance
                            .hides_compact_header()
                            .is_some_and(|hidden| hidden.get())),
                    clip_scope: bounds,
                    leaf: Some(instance.leaf),
                    active_resource: active_resource.clone(),
                    placements: placements.clone(),
                    leaves: leaves.clone(),
                },
            );
        }
        let visible_resources: Vec<ResourceKey> = current
            .panes
            .iter()
            .filter(|(leaf, _)| {
                self.main_page.is_none()
                    && visible_leaf.is_none_or(|only| only == **leaf)
                    && hidden_leaf != Some(**leaf)
            })
            .filter_map(|(_, pane)| pane.selected.clone())
            .collect();
        let tucked_resources: Vec<ResourceKey> = self
            .tucked_tabs()
            .into_iter()
            .map(|tab| tab.resource)
            .collect();
        *self.frame_facts.borrow_mut() = FrameProjectionFacts {
            active_resource: active_resource.clone(),
            placements: placements.clone(),
            leaves: leaves.clone(),
            visible_resources,
            tucked_resources,
            stage_placements,
            maximized,
        };
        let mut live_resources = HashSet::new();
        for instance in self.instances.values() {
            if instance.slot != SurfaceSlot::Tiling {
                continue;
            }
            if self
                .registry
                .descriptor(instance.kind)
                .is_some_and(|descriptor| descriptor.listed_in_sidebar)
            {
                live_resources.insert(instance.key.resource.clone());
            }
        }
        {
            let mut open_panels = self.open_panels.borrow_mut();
            open_panels.retain(|resource, _| live_resources.contains(resource));
            for instance in self.instances.values() {
                if instance.slot != SurfaceSlot::Tiling
                    || !live_resources.contains(&instance.key.resource)
                    || open_panels.contains_key(&instance.key.resource)
                {
                    continue;
                }
                if let Some(tab) = instance.instance.tab_presentation() {
                    let sidebar_decoration = instance
                        .instance
                        .tab_sidebar_decoration()
                        .unwrap_or_else(|| tab.decoration.clone());
                    let sidebar_status = instance.instance.tab_sidebar_status();
                    open_panels.insert(
                        instance.key.resource.clone(),
                        OpenPanelSummary {
                            resource: instance.key.resource.clone(),
                            title: tab.title,
                            accessibility: tab.accessibility,
                            status: instance.instance.tab_status(),
                            renders_status: instance.instance.tab_renders_status(),
                            decoration: tab.decoration,
                            sidebar_decoration,
                            sidebar_status,
                        },
                    );
                }
            }
        }
        *self.facts.borrow_mut() = facts.clone();
        self.facts_counter = self.facts_counter.wrapping_add(1);
        let version = self.facts_counter;
        // Release the `Stored` borrow before notifying: observers read it.
        if let Some(signal) = self.facts_version.try_with(|signal| *signal) {
            signal.set(version);
        }

        // Lifecycle is a transition, never a repeated fact.
        for instance in self.instances.values_mut() {
            let current = facts.get(&instance.key).cloned().unwrap_or_default();
            let previous = instance.last_facts.clone();
            let mut events = Vec::new();
            if current.visible != previous.visible {
                events.push(if current.visible {
                    LifecycleEvent::Shown
                } else {
                    LifecycleEvent::Hidden
                });
            }
            if current.focused != previous.focused {
                events.push(if current.focused {
                    LifecycleEvent::Focused
                } else {
                    LifecycleEvent::Blurred
                });
            }
            instance.last_facts = current;
            for event in events {
                instance.instance.on_lifecycle(event);
            }
        }
    }

    fn facts_memo<T: PartialEq + 'static>(
        &self,
        key: &InstanceKey,
        read: impl Fn(&InstanceFacts) -> T + 'static,
    ) -> Memo<T> {
        let facts = self.facts.clone();
        let version = self.facts_version;
        let key = key.clone();
        computed(move || {
            version.try_with(|signal| {
                let _version = signal.get();
            });
            facts
                .borrow()
                .get(&key)
                .map(&read)
                .unwrap_or_else(|| read(&InstanceFacts::default()))
        })
    }

    fn frame_facts_memo<T: PartialEq + 'static>(
        &self,
        read: impl Fn(&FrameProjectionFacts) -> T + 'static,
    ) -> Memo<T> {
        let frame_facts = self.frame_facts.clone();
        let version = self.facts_version;
        computed(move || {
            version.try_with(|signal| {
                let _version = signal.get();
            });
            read(&frame_facts.borrow())
        })
    }

    fn frame_snapshot(&self) -> HostSnapshot {
        let mut snapshot = self.snapshot.clone();
        snapshot.maximized = self.frame_facts_memo(|facts| facts.maximized);
        snapshot.active_resource = self.frame_facts_memo(|facts| facts.active_resource.clone());
        snapshot.placements = self.frame_facts_memo(|facts| facts.placements.clone());
        snapshot.leaves = self.frame_facts_memo(|facts| facts.leaves.clone());
        snapshot.visible_resources = self.frame_facts_memo(|facts| facts.visible_resources.clone());
        snapshot.tucked_resources = self.frame_facts_memo(|facts| facts.tucked_resources.clone());
        snapshot.stage_placements = self.frame_facts_memo(|facts| facts.stage_placements.clone());
        snapshot
    }

    /// The host snapshot one instance sees: global facts plus its own
    /// visibility, focus, bounds and maximized state.
    pub fn snapshot_for(&self, key: &InstanceKey) -> HostSnapshot {
        let mut snapshot = self.frame_snapshot();
        snapshot.visible = self.facts_memo(key, |facts| facts.visible);
        snapshot.focused = self.facts_memo(key, |facts| facts.focused);
        snapshot.bounds = self.facts_memo(key, |facts| facts.bounds);
        snapshot.maximized = self.facts_memo(key, |facts| facts.maximized);
        snapshot.header_visible = self.facts_memo(key, |facts| facts.header_visible);
        snapshot.clip_scope = self.facts_memo(key, |facts| facts.clip_scope);
        snapshot.leaf_id = self.facts_memo(key, |facts| facts.leaf);
        snapshot.active_resource = self.facts_memo(key, |facts| facts.active_resource.clone());
        snapshot.placements = self.facts_memo(key, |facts| facts.placements.clone());
        snapshot.leaves = self.facts_memo(key, |facts| facts.leaves.clone());
        snapshot
    }

    /// The facts last projected for one instance.
    pub fn instance_facts(&self, key: &InstanceKey) -> InstanceFacts {
        self.facts.borrow().get(key).cloned().unwrap_or_default()
    }

    /// The bridge one instance talks through. Commands are queued with their
    /// source so `CloseSelf` and `ToggleMaximizeSelf` know who asked.
    fn bridge_for(&self, source: InstanceKey) -> HostBridge {
        let snapshot = self.snapshot_for(&source);
        let saved_label = self.persisted_labels.get(&source.resource).cloned();
        let commands = self.commands.clone();
        let wake = self.services.command_wake.clone();
        let sink = Rc::new(move |command: HostCommand| {
            commands.borrow_mut().push(QueuedCommand {
                source: Some(source.clone()),
                command,
            });
            if let Some(wake) = &wake {
                wake();
            }
        });
        self.bridge(snapshot, sink).with_saved_label(saved_label)
    }

    pub fn primary_launcher(&self) -> Option<nsh_core::prelude::AnyElement> {
        self.registry
            .providers()
            .find(|p| p.descriptor().primary_candidate)?
            .mount_launcher(self.bridge(self.frame_snapshot(), self.command_sink()))
    }

    pub fn primary_empty(&self) -> Option<nsh_core::prelude::AnyElement> {
        self.registry
            .providers()
            .find(|p| p.descriptor().primary_candidate)?
            .mount_empty(
                self.bridge(self.frame_snapshot(), self.command_sink()),
                self.active_leaf(),
            )
    }

    pub fn sidebar_sections(&self) -> Vec<nsh_core::prelude::AnyElement> {
        let snapshot = self.frame_snapshot();
        let sink = self.command_sink();
        self.registry
            .providers()
            .filter_map(|provider| {
                provider.mount_sidebar_section(self.bridge(snapshot.clone(), sink.clone()))
            })
            .collect()
    }

    pub fn search_entries(&self, query: &str) -> Vec<SearchEntry> {
        self.registry
            .providers()
            .flat_map(|provider| provider.search_entries(query))
            .collect()
    }

    pub fn persisted_resource_title(
        &self,
        resource: &ResourceKey,
        label: Option<&str>,
    ) -> Option<String> {
        self.registry
            .provider(resource.kind)
            .and_then(|provider| provider.persisted_title(resource, label))
    }

    pub fn host_bridge(&self) -> HostBridge {
        self.bridge(self.frame_snapshot(), self.command_sink())
    }

    fn bridge(&self, snapshot: HostSnapshot, sink: Rc<dyn Fn(HostCommand)>) -> HostBridge {
        HostBridge::new(
            snapshot,
            HostDependencies {
                commands: sink,
                daemon: self.services.daemon.clone(),
                native: self.services.native.clone(),
                workers: self.services.workers.clone(),
                events: self.services.events.clone(),
                requests: self.services.requests.clone(),
                guards: self.services.guards.clone(),
                demands: self.services.demands.clone(),
                services: self.services.services.clone(),
                open_panels: self.open_panels.clone(),
            },
        )
    }

    pub fn queued_commands(&self) -> usize {
        self.commands.borrow().len()
    }

    /// Open a panel by provider kind.
    pub fn open_panel(
        &mut self,
        slot: SurfaceSlot,
        resource: ResourceKey,
        placement: PlacementHint,
    ) -> Result<InstanceKey, FrameError> {
        let result = self.open_panel_inner(slot, resource, placement);
        self.sync_facts();
        result
    }

    fn relocate_existing_for_placement(&mut self, key: &InstanceKey, placement: PlacementHint) {
        match placement {
            PlacementHint::Leaf(target) => {
                if self.pane(target).is_some_and(|pane| pane.items.is_empty()) {
                    let _ = self.move_panel(key, target);
                }
            }
            PlacementHint::AppendToStage => {
                if self.snapshot.compact.get() || self.snapshot.single_pane.get() {
                    return;
                }
                let in_active_stage = self
                    .instances
                    .get(key)
                    .and_then(|inst| self.stage_for_leaf(inst.leaf))
                    == Some(self.active_stage);
                if in_active_stage {
                    return;
                }
                let active = self.active_leaf();
                let target = if self.pane(active).is_some_and(|pane| pane.items.is_empty()) {
                    active
                } else {
                    self.append_to_stage_leaf()
                };
                let _ = self.move_panel(key, target);
            }
            _ => {}
        }
    }

    fn open_panel_inner(
        &mut self,
        slot: SurfaceSlot,
        resource: ResourceKey,
        placement: PlacementHint,
    ) -> Result<InstanceKey, FrameError> {
        let provider = self
            .registry
            .provider(resource.kind)
            .ok_or(FrameError::UnknownKind(resource.kind))?;
        let descriptor = provider.descriptor();
        if descriptor.slot != slot {
            return Err(FrameError::SlotMismatch {
                kind: descriptor.kind,
                expected: slot,
                actual: descriptor.slot,
            });
        }
        let merge = provider.merge_key(&resource);
        if let Some(merge) = &merge
            && let Some(existing) = self
                .instances
                .values()
                .find(|instance| instance.merge.as_deref() == Some(merge.as_str()))
                .map(|instance| instance.key.clone())
        {
            self.relocate_existing_for_placement(&existing, placement);
            self.focus_instance(&existing);
            return Ok(existing);
        }

        match slot {
            SurfaceSlot::Tiling => {
                let key = self.instance_key(&resource);
                if self.instances.contains_key(&key) {
                    self.relocate_existing_for_placement(&key, placement);
                    self.focus_instance(&key);
                    return Ok(key);
                }
                let leaf = match placement {
                    PlacementHint::ActivePane | PlacementHint::ReuseOrActive => self.active_leaf(),
                    PlacementHint::NewStage => self.open_new_stage(),
                    PlacementHint::Companion => {
                        let target = self.companion_target_leaf(descriptor.min_size.min_width);
                        if target != self.active_leaf()
                            && self.current_stage().panes.len() == 2
                            && self.pane(target).is_some_and(|pane| !pane.items.is_empty())
                        {
                            self.promote_leaf_items_to_stages(target);
                        }
                        target
                    }
                    PlacementHint::SplitRight => self.split_active(SplitAxis::Horizontal),
                    PlacementHint::SplitDown => self.split_active(SplitAxis::Vertical),
                    PlacementHint::Leaf(target) => {
                        if self.pane(target).is_some() {
                            target
                        } else {
                            self.open_new_stage()
                        }
                    }
                    PlacementHint::AppendToStage => {
                        if self.snapshot.compact.get() || self.snapshot.single_pane.get() {
                            self.open_new_stage()
                        } else if self
                            .pane(self.active_leaf())
                            .is_some_and(|pane| pane.items.is_empty())
                        {
                            self.active_leaf()
                        } else {
                            self.append_to_stage_leaf()
                        }
                    }
                };
                let bridge = self.bridge_for(key.clone());
                let instance = provider.instantiate(resource.clone(), bridge);
                let drag_policy = provider.drag_policy();
                self.instances.insert(
                    key.clone(),
                    Instance {
                        key: key.clone(),
                        leaf,
                        slot,
                        kind: descriptor.kind,
                        merge,
                        drag_policy,
                        close_weight: descriptor.close_order_weight,
                        instance,
                        last_active_seq: 0,
                        last_facts: InstanceFacts::default(),
                    },
                );
                if let Some(pane) = self.pane_mut(leaf) {
                    if !pane.items.contains(&resource) {
                        pane.items.push(resource.clone());
                    }
                    pane.selected = Some(resource);
                }
                if let Some(stage_idx) = self.stage_index_for_leaf(leaf) {
                    self.active_stage = self.stages[stage_idx].id;
                    self.stages[stage_idx].active_leaf = leaf;
                }
                Ok(key)
            }
            SurfaceSlot::RightDrawer => {
                let drawer = descriptor
                    .drawer
                    .as_ref()
                    .ok_or(FrameError::DrawerMissing(descriptor.kind))?;
                self.show_drawer(drawer.id)?;
                Ok(self.instance_key(&ResourceKey::new(drawer.id, "drawer")))
            }
            SurfaceSlot::MainPage => {
                if self.drawer.closing {
                    self.finish_close_drawer();
                }
                let key = self.instance_key(&resource);
                if !self.instances.contains_key(&key) {
                    let bridge = self.bridge_for(key.clone());
                    let instance = provider.instantiate(resource.clone(), bridge);
                    let drag_policy = provider.drag_policy();
                    self.instances.insert(
                        key.clone(),
                        Instance {
                            key: key.clone(),
                            leaf: self.active_leaf(),
                            slot,
                            kind: descriptor.kind,
                            merge,
                            drag_policy,
                            close_weight: descriptor.close_order_weight,
                            instance,
                            last_active_seq: 0,
                            last_facts: InstanceFacts::default(),
                        },
                    );
                }
                self.main_page = Some(key.clone());
                Ok(key)
            }
        }
    }

    fn open_new_stage(&mut self) -> LeafId {
        let active_empty = {
            let current = self.current_stage();
            current.panes.len() == 1
                && current
                    .panes
                    .get(&current.active_leaf)
                    .is_some_and(|pane| pane.items.is_empty())
        };
        if active_empty {
            return self.active_leaf();
        }
        let stage_id = self.next_stage;
        self.next_stage += 1;
        let leaf = self.next_leaf;
        self.next_leaf += 1;
        let insert_at = self
            .stage_index(self.active_stage)
            .map_or(self.stages.len(), |idx| idx + 1);
        self.stages
            .insert(insert_at, StageState::single(stage_id, leaf));
        self.active_stage = stage_id;
        leaf
    }

    pub fn promote_leaf_items_to_stages(&mut self, leaf: LeafId) {
        let displaced = {
            let Some(pane) = self.pane_mut(leaf) else {
                return;
            };
            let items = std::mem::take(&mut pane.items);
            pane.selected = None;
            items
        };
        if displaced.is_empty() {
            return;
        }
        let insert_at = self
            .stage_index_for_leaf(leaf)
            .or_else(|| self.stage_index(self.active_stage))
            .map_or(self.stages.len(), |idx| idx + 1);
        for (offset, resource) in displaced.into_iter().enumerate() {
            let stage_id = self.next_stage;
            self.next_stage += 1;
            let fresh_leaf = self.next_leaf;
            self.next_leaf += 1;
            let mut stage = StageState::single(stage_id, fresh_leaf);
            if let Some(pane) = stage.panes.get_mut(&fresh_leaf) {
                pane.items.push(resource.clone());
                pane.selected = Some(resource.clone());
            }
            if let Some(key) = self
                .instance_for_resource(&resource)
                .map(|instance| instance.key.clone())
                && let Some(instance) = self.instances.get_mut(&key)
            {
                instance.leaf = fresh_leaf;
            }
            self.stages.insert(insert_at + offset, stage);
        }
    }

    fn is_companion_replaceable(&self, leaf: LeafId) -> bool {
        let Some(pane) = self.pane(leaf) else {
            return false;
        };
        let Some(resource) = pane.selected.as_ref().or_else(|| pane.items.first()) else {
            return true;
        };
        let Some(instance) = self.instance_for_resource(resource) else {
            return false;
        };
        instance.drag_policy != DragPolicy::Fixed
            && self
                .registry
                .descriptor(instance.kind)
                .is_some_and(|descriptor| descriptor.primary_candidate)
    }

    fn companion_target_leaf(&mut self, incoming_min_width: f32) -> LeafId {
        let active_leaf = self.active_leaf();
        if self.snapshot.compact.get() || self.snapshot.single_pane.get() {
            return active_leaf;
        }
        let stage = self.stage_geometry();
        let pane_count = self.current_stage().panes.len();
        match pane_count {
            0 => active_leaf,
            1 => {
                let active_empty = self
                    .pane(active_leaf)
                    .is_some_and(|pane| pane.items.is_empty());
                if active_empty {
                    return active_leaf;
                }
                let active_min = self.leaf_min_size(active_leaf).0;
                let min_split_width = active_min + DIVIDER_GAP + incoming_min_width;
                if stage.tiling_viewport[2] > 0.0
                    && stage.tiling_viewport[2] + 0.01 < min_split_width
                {
                    return active_leaf;
                }
                self.split_leaf_inner(active_leaf, SplitEdge::Right, DEFAULT_COMPANION_SPLIT_RATIO)
                    .unwrap_or(active_leaf)
            }
            2 => {
                if stage.single_pane != SinglePaneReason::None {
                    return active_leaf;
                }
                let other = self
                    .current_stage()
                    .tiling
                    .leaves()
                    .into_iter()
                    .find(|candidate| *candidate != active_leaf);
                match other {
                    Some(leaf) if self.is_companion_replaceable(leaf) => leaf,
                    _ => active_leaf,
                }
            }
            _ => active_leaf,
        }
    }

    fn append_to_stage_leaf(&mut self) -> LeafId {
        let active = self.active_leaf();
        if self.pane(active).is_some_and(|pane| pane.items.is_empty()) {
            return active;
        }
        let geom = self.stage_geometry();
        let leaves = self.current_stage().tiling.leaves();
        let fallback_w = geom.tiling_viewport[2].max(0.0);
        let fallback_h = geom.tiling_viewport[3].max(0.0);
        struct Candidate {
            leaf: LeafId,
            w: f32,
            h: f32,
            area: f32,
            can_h: bool,
            can_v: bool,
            splittable: bool,
        }
        let candidates: Vec<Candidate> = leaves
            .into_iter()
            .map(|leaf| {
                let (w, h) = geom
                    .leaf_rects
                    .get(&leaf)
                    .map(|rect| (rect[2].max(0.0), rect[3].max(0.0)))
                    .filter(|(rw, rh)| *rw > 0.0 && *rh > 0.0)
                    .unwrap_or((fallback_w, fallback_h));
                let (min_w, min_h) = self.leaf_min_size(leaf);
                let can_h = w >= 2.0 * min_w + DIVIDER_GAP - 0.5;
                let can_v = h >= 2.0 * min_h + DIVIDER_GAP - 0.5;
                Candidate {
                    leaf,
                    w,
                    h,
                    area: w * h,
                    can_h,
                    can_v,
                    splittable: can_h || can_v,
                }
            })
            .collect();
        let has_splittable = candidates.iter().any(|c| c.splittable);
        let pool: Vec<&Candidate> = candidates
            .iter()
            .filter(|c| !has_splittable || c.splittable)
            .collect();
        let max_area = pool.iter().map(|c| c.area).fold(0.0_f32, f32::max);
        let tied: Vec<&Candidate> = pool
            .into_iter()
            .filter(|c| c.area >= max_area * 0.98)
            .collect();
        let chosen = tied
            .iter()
            .copied()
            .find(|c| c.leaf == active)
            .or_else(|| tied.last().copied())
            .expect("stage always has at least one leaf");
        let axis = if chosen.can_h && !chosen.can_v {
            SplitAxis::Horizontal
        } else if chosen.can_v && !chosen.can_h {
            SplitAxis::Vertical
        } else if chosen.w >= chosen.h * 1.15 {
            SplitAxis::Horizontal
        } else {
            SplitAxis::Vertical
        };
        let fresh = self
            .split_leaf(chosen.leaf, axis)
            .expect("chosen leaf exists");
        self.current_stage_mut().tiling.rebalance_ratios();
        fresh
    }

    pub fn rebalance_splits(&mut self) {
        self.current_stage_mut().tiling.rebalance_ratios();
        self.sync_facts();
    }

    fn split_active(&mut self, axis: SplitAxis) -> LeafId {
        self.split_leaf(self.active_leaf(), axis)
            .expect("the active leaf exists")
    }

    fn split_leaf_inner(
        &mut self,
        leaf: LeafId,
        edge: SplitEdge,
        ratio: f32,
    ) -> Result<LeafId, FrameError> {
        let stage_idx = self
            .stage_index_for_leaf(leaf)
            .ok_or(FrameError::UnknownLeaf(leaf))?;
        let fresh = self.next_leaf;
        self.next_leaf += 1;
        let (first, second) = if edge.before() {
            (TilingNode::Leaf(fresh), TilingNode::Leaf(leaf))
        } else {
            (TilingNode::Leaf(leaf), TilingNode::Leaf(fresh))
        };
        let replacement = TilingNode::Split {
            axis: edge.axis(),
            ratio: ratio.clamp(0.1, 0.9),
            first: Box::new(first),
            second: Box::new(second),
        };
        let stage = &mut self.stages[stage_idx];
        stage.maximized_leaf = None;
        stage.tiling.replace_leaf(leaf, replacement);
        stage.panes.insert(fresh, PaneState::default());
        stage.active_leaf = fresh;
        self.active_stage = stage.id;
        self.sync_facts();
        Ok(fresh)
    }

    /// Split the active leaf and return the new leaf.
    pub fn split(&mut self, axis: SplitAxis) -> LeafId {
        self.split_active(axis)
    }

    /// Split one named leaf and return the new sibling.
    pub fn split_leaf(&mut self, leaf: LeafId, axis: SplitAxis) -> Result<LeafId, FrameError> {
        let edge = match axis {
            SplitAxis::Horizontal => SplitEdge::Right,
            SplitAxis::Vertical => SplitEdge::Bottom,
        };
        self.split_leaf_inner(leaf, edge, 0.5)
    }

    /// Split one named leaf on a specific edge (`Left`/`Top` place the new leaf first).
    pub fn split_leaf_edge(&mut self, leaf: LeafId, edge: SplitEdge) -> Result<LeafId, FrameError> {
        self.split_leaf_inner(leaf, edge, 0.5)
    }

    /// Split one leaf with a chosen placement and ratio (used by host adapters).
    pub fn split_leaf_at(
        &mut self,
        leaf: LeafId,
        axis: SplitAxis,
        first: bool,
        ratio: f32,
    ) -> Result<LeafId, FrameError> {
        let edge = match (axis, first) {
            (SplitAxis::Horizontal, true) => SplitEdge::Left,
            (SplitAxis::Horizontal, false) => SplitEdge::Right,
            (SplitAxis::Vertical, true) => SplitEdge::Top,
            (SplitAxis::Vertical, false) => SplitEdge::Bottom,
        };
        self.split_leaf_inner(leaf, edge, ratio)
    }

    /// Wrap the whole tiling tree against an outer edge (`Left`/`Right`/`Top`/`Bottom`).
    pub fn split_root_edge(&mut self, edge: SplitEdge) -> LeafId {
        let fresh = self.next_leaf;
        self.next_leaf += 1;
        let stage = self.current_stage_mut();
        stage.maximized_leaf = None;
        stage.tiling.wrap_root(edge, fresh, 0.5);
        stage.panes.insert(fresh, PaneState::default());
        stage.active_leaf = fresh;
        self.sync_facts();
        fresh
    }

    /// Swap two existing leaves in place in the tiling tree.
    pub fn swap_leaves(&mut self, a: LeafId, b: LeafId) -> Result<(), FrameError> {
        let stage_idx = self
            .stage_index_for_leaf(a)
            .ok_or(FrameError::UnknownLeaf(a))?;
        if !self.stages[stage_idx].contains_leaf(b) {
            return Err(FrameError::UnknownLeaf(b));
        }
        let stage = &mut self.stages[stage_idx];
        stage.maximized_leaf = None;
        stage.tiling.swap_leaves(a, b);
        self.active_stage = stage.id;
        self.sync_facts();
        Ok(())
    }

    pub fn focus_instance(&mut self, key: &InstanceKey) {
        let Some(instance) = self.instances.get(key) else {
            return;
        };
        let leaf = instance.leaf;
        let resource = instance.key.resource.clone();
        let Some(stage_idx) = self.stage_index_for_leaf(leaf) else {
            return;
        };
        let stage_id = self.stages[stage_idx].id;
        let hidden_by_maximize = self.stages[stage_idx]
            .maximized_leaf
            .is_some_and(|max| max != leaf);
        let already_active = self.active_stage == stage_id
            && !hidden_by_maximize
            && self.stages[stage_idx].active_leaf == leaf
            && self.stages[stage_idx]
                .panes
                .get(&leaf)
                .is_some_and(|pane| pane.selected.as_ref() == Some(&resource));
        if already_active {
            return;
        }
        let stage = &mut self.stages[stage_idx];
        if hidden_by_maximize {
            stage.maximized_leaf = None;
        }
        if let Some(pane) = stage.panes.get_mut(&leaf) {
            pane.select(&resource);
        }
        stage.active_leaf = leaf;
        self.active_stage = stage_id;
        self.sync_facts();
    }

    pub fn focus_resource(&mut self, resource: &ResourceKey) -> Result<(), FrameError> {
        let key = self
            .instance_for_resource(resource)
            .map(|instance| instance.key.clone())
            .ok_or_else(|| FrameError::UnknownPanel(resource.clone()))?;
        self.focus_instance(&key);
        Ok(())
    }

    /// Install an optional window-owned focus hook. `None` (the default)
    /// keeps the frame's generic content-focus activation.
    pub fn set_window_focus_hook(&mut self, hook: Option<Rc<dyn WindowFocusHook>>) {
        self.focus_hook = hook;
    }

    /// Focus entering a panel body: ask the optional window hook first, then
    /// activate the instance through the same idempotent path as tab focus.
    pub fn content_focus(&mut self, resource: &ResourceKey) -> Result<(), FrameError> {
        let (key, leaf) = {
            let instance = self
                .instance_for_resource(resource)
                .ok_or_else(|| FrameError::UnknownPanel(resource.clone()))?;
            (instance.key.clone(), instance.leaf)
        };
        let target = ContentFocus {
            leaf,
            resource: resource.clone(),
        };
        if let Some(hook) = self.focus_hook.clone()
            && !hook.begin_content_focus(&target)
        {
            return Ok(());
        }
        self.focus_instance(&key);
        if let Some(hook) = self.focus_hook.clone() {
            hook.content_focused(&target);
        }
        Ok(())
    }

    pub fn focus_leaf(&mut self, leaf: LeafId) -> Result<(), FrameError> {
        let stage_idx = self
            .stage_index_for_leaf(leaf)
            .ok_or(FrameError::UnknownLeaf(leaf))?;
        let stage_id = self.stages[stage_idx].id;
        let mut changed = self.active_stage != stage_id;
        self.active_stage = stage_id;
        let stage = &mut self.stages[stage_idx];
        if stage.maximized_leaf.is_some_and(|max| max != leaf) {
            stage.maximized_leaf = None;
            changed = true;
        }
        if stage.active_leaf != leaf {
            stage.active_leaf = leaf;
            changed = true;
        }
        if changed {
            self.sync_facts();
        }
        Ok(())
    }

    pub fn close_leaf(&mut self, leaf: LeafId) -> Result<(), FrameError> {
        let items = self
            .pane(leaf)
            .map(|pane| pane.items.clone())
            .ok_or(FrameError::UnknownLeaf(leaf))?;
        if items.is_empty() {
            self.collapse_leaf(leaf);
            self.sync_facts();
            return Ok(());
        }
        for item in items {
            self.request_close_resource(&item)?;
        }
        Ok(())
    }

    pub fn close_other_panels(&mut self, keep: &ResourceKey) -> Result<(), FrameError> {
        let leaf = self
            .instance_for_resource(keep)
            .map(|instance| instance.leaf)
            .ok_or_else(|| FrameError::UnknownPanel(keep.clone()))?;
        let others: Vec<ResourceKey> = self
            .pane(leaf)
            .map(|pane| {
                pane.items
                    .iter()
                    .filter(|item| *item != keep)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for item in others {
            self.request_close_resource(&item)?;
        }
        if self.instance_for_resource(keep).is_some() {
            let _ = self.focus_resource(keep);
        }
        Ok(())
    }

    pub fn select(&mut self, leaf: LeafId, resource: &ResourceKey) -> bool {
        let Some(stage_idx) = self.stage_index_for_leaf(leaf) else {
            return false;
        };
        let selected = self.stages[stage_idx]
            .panes
            .get_mut(&leaf)
            .is_some_and(|pane| pane.select(resource));
        if selected {
            self.active_stage = self.stages[stage_idx].id;
            self.stages[stage_idx].active_leaf = leaf;
            self.sync_facts();
        }
        selected
    }

    /// Move one instance to another leaf without changing its identity.
    pub fn move_panel(&mut self, key: &InstanceKey, target: LeafId) -> Result<(), FrameError> {
        let Some(target_stage_idx) = self.stage_index_for_leaf(target) else {
            return Err(FrameError::UnknownLeaf(target));
        };
        let (resource, source, policy) = {
            let instance = self
                .instances
                .get(key)
                .ok_or_else(|| FrameError::UnknownPanel(key.resource.clone()))?;
            (
                instance.key.resource.clone(),
                instance.leaf,
                instance.drag_policy,
            )
        };
        if policy == DragPolicy::Fixed {
            return Err(FrameError::FixedPanel);
        }
        if source == target {
            return Ok(());
        }
        if let Some(pane) = self.pane_mut(source) {
            pane.remove(&resource);
        }
        let target_stage_id = self.stages[target_stage_idx].id;
        if let Some(pane) = self.stages[target_stage_idx].panes.get_mut(&target) {
            if !pane.items.contains(&resource) {
                pane.items.push(resource.clone());
            }
            pane.selected = Some(resource);
        }
        self.stages[target_stage_idx].active_leaf = target;
        self.active_stage = target_stage_id;
        if let Some(instance) = self.instances.get_mut(key) {
            instance.leaf = target;
        }
        self.collapse_leaf(source);
        self.sync_facts();
        Ok(())
    }

    /// Moves a resource to a leaf, optionally at a specific tab index.
    pub fn move_resource_to(
        &mut self,
        resource: &ResourceKey,
        target: LeafId,
        target_index: Option<usize>,
    ) -> Result<(), FrameError> {
        let key = self
            .instance_for_resource(resource)
            .map(|instance| instance.key.clone())
            .ok_or_else(|| FrameError::UnknownPanel(resource.clone()))?;
        if self.pane(target).is_none() {
            return Err(FrameError::UnknownLeaf(target));
        }
        let source = self.instances.get(&key).map(|instance| instance.leaf);
        if source != Some(target) {
            self.move_panel(&key, target)?;
        }
        if let Some(pane) = self.pane_mut(target)
            && let Some(position) = pane.items.iter().position(|item| item == resource)
        {
            let item = pane.items.remove(position);
            let index = target_index
                .map(|index| index.min(pane.items.len()))
                .unwrap_or(pane.items.len());
            pane.items.insert(index, item);
            pane.selected = Some(resource.clone());
        }
        self.sync_facts();
        Ok(())
    }

    /// Reset the whole surface to one fresh panel for a workspace.
    pub fn reset_surface(&mut self, resource: ResourceKey) -> Result<(), FrameError> {
        for instance in self.instances.values() {
            instance.instance.on_lifecycle(LifecycleEvent::Disposed);
        }
        self.instances.clear();
        self.open_panels.borrow_mut().clear();
        self.facts.borrow_mut().clear();
        self.stages = vec![StageState::single(0, 0)];
        self.active_stage = 0;
        self.next_stage = 1;
        self.next_leaf = 1;
        self.main_page = None;
        self.drawer = DrawerState::default();
        self.close_queue = CloseQueue::new();
        self.close_errors.clear();
        self.toasts.clear();
        self.modals.clear();
        self.reconnect_requested = false;
        self.pending_workspace = None;
        self.layout_generation = self.layout_generation.wrapping_add(1);
        self.sync_facts();
        self.open_panel(
            crate::plugin::SurfaceSlot::Tiling,
            resource,
            PlacementHint::ActivePane,
        )?;
        Ok(())
    }

    /// Closes the current main page instance, if any.
    pub fn close_main_page(&mut self) {
        if let Some(key) = self.main_page.clone() {
            let _ = self.retire_resource(&key.resource);
        }
        self.main_page = None;
        self.sync_facts();
    }

    /// Remove an empty leaf, giving its space to the sibling, or remove an
    /// empty stage when other stages remain.
    pub fn collapse_leaf(&mut self, leaf: LeafId) -> bool {
        let Some(stage_idx) = self.stage_index_for_leaf(leaf) else {
            return false;
        };
        if self.stages[stage_idx]
            .panes
            .get(&leaf)
            .is_none_or(|pane| !pane.items.is_empty())
        {
            return false;
        }
        if self.stages[stage_idx].panes.len() <= 1 {
            if self.stages.len() <= 1 {
                return false;
            }
            let removed = self.stages.remove(stage_idx);
            if self.active_stage == removed.id {
                let fallback_idx = stage_idx.min(self.stages.len() - 1);
                self.active_stage = self.stages[fallback_idx].id;
            }
            self.sync_facts();
            return true;
        }
        let stage = &mut self.stages[stage_idx];
        let Some(tiling) = stage.tiling.without_leaf(leaf) else {
            return false;
        };
        stage.tiling = tiling;
        stage.panes.remove(&leaf);
        if stage.active_leaf == leaf {
            stage.active_leaf = stage.panes.keys().next().copied().unwrap_or(0);
        }
        if stage.maximized_leaf == Some(leaf) || stage.panes.len() <= 1 {
            stage.maximized_leaf = None;
        }
        self.sync_facts();
        true
    }

    /// Fill an empty leaf with the first registered primary candidate.
    pub fn ensure_primary(&mut self, leaf: LeafId) -> Result<Option<InstanceKey>, FrameError> {
        self.ensure_primary_except(leaf, None)
    }

    /// Return the selected tiling resource of the active stage's active leaf.
    pub fn active_tiling_resource(&self) -> Option<ResourceKey> {
        let current = self.current_stage();
        current
            .panes
            .get(&current.active_leaf)
            .and_then(|pane| pane.selected.clone())
    }

    /// Stage one persisted label before incrementally mounting a resource.
    pub fn set_persisted_label(&mut self, resource: ResourceKey, label: String) {
        if label.len() <= MAX_PERSISTED_LABEL_BYTES {
            self.persisted_labels.insert(resource, label);
        }
    }

    /// Seed the MRU activation sequence for an existing resource from external sync.
    pub fn set_resource_activity_seq(&mut self, resource: &ResourceKey, seq: u64) {
        self.activation_seq = self.activation_seq.max(seq);
        for instance in self.instances.values_mut() {
            if &instance.key.resource == resource {
                instance.last_active_seq = seq;
            }
        }
    }

    fn ensure_primary_except(
        &mut self,
        leaf: LeafId,
        closed: Option<&ResourceKey>,
    ) -> Result<Option<InstanceKey>, FrameError> {
        let mut excluded = HashSet::new();
        if let Some(resource) = closed {
            excluded.insert(resource.clone());
        }
        self.ensure_primary_except_set(leaf, &excluded)
    }

    fn ensure_primary_except_set(
        &mut self,
        leaf: LeafId,
        closed: &HashSet<ResourceKey>,
    ) -> Result<Option<InstanceKey>, FrameError> {
        if self.pane(leaf).is_none_or(|pane| !pane.items.is_empty()) {
            return Ok(None);
        }
        let Some(kind) = self
            .registry
            .descriptors()
            .find(|descriptor| {
                descriptor.slot == SurfaceSlot::Tiling && descriptor.primary_candidate
            })
            .map(|descriptor| descriptor.kind)
        else {
            return Ok(None);
        };
        let Some(resource) = self
            .registry
            .provider(kind)
            .and_then(|provider| provider.primary_resource())
        else {
            return Ok(None);
        };
        if closed.contains(&resource) || self.instance_for_resource(&resource).is_some() {
            return Ok(None);
        }
        let _ = self.focus_leaf(leaf);
        self.open_panel(SurfaceSlot::Tiling, resource, PlacementHint::ActivePane)
            .map(Some)
    }

    pub fn maximize(&mut self, leaf: LeafId) -> bool {
        let Some(stage_idx) = self.stage_index_for_leaf(leaf) else {
            return false;
        };
        let stage = &mut self.stages[stage_idx];
        if stage.panes.len() > 1 && stage.tiling.contains(leaf) {
            stage.maximized_leaf = Some(leaf);
            stage.active_leaf = leaf;
            self.active_stage = stage.id;
            self.sync_facts();
            true
        } else {
            false
        }
    }

    pub fn restore_maximize(&mut self) {
        self.current_stage_mut().maximized_leaf = None;
        self.sync_facts();
    }

    pub fn toggle_maximize(&mut self, leaf: LeafId) -> bool {
        if self.maximized_leaf() == Some(leaf) {
            self.restore_maximize();
            true
        } else {
            self.maximize(leaf)
        }
    }

    pub fn tucked_tabs(&self) -> Vec<TuckedTab> {
        let current = self.current_stage();
        let Some(survivor) = current
            .maximized_leaf
            .filter(|leaf| current.tiling.contains(*leaf))
        else {
            return Vec::new();
        };
        let mut tabs = Vec::new();
        for leaf in current.tiling.leaves() {
            if leaf == survivor {
                continue;
            }
            let Some(pane) = current.panes.get(&leaf) else {
                continue;
            };
            for resource in &pane.items {
                let instance = self.instance_for_resource(resource);
                let title = instance
                    .and_then(|entry| entry.instance.tab_presentation())
                    .map(|pres| pres.title.get_untracked())
                    .or_else(|| self.persisted_labels.get(resource).cloned())
                    .unwrap_or_else(|| resource.key.clone());
                let icon = instance
                    .and_then(|entry| self.registry.descriptor(entry.kind))
                    .and_then(|descriptor| descriptor.icon);
                let status = instance
                    .and_then(|entry| entry.instance.tab_status())
                    .map(|memo| memo.get_untracked());
                tabs.push(TuckedTab {
                    leaf,
                    resource: resource.clone(),
                    title,
                    icon,
                    status,
                });
            }
        }
        tabs
    }

    pub fn restore_tucked(&mut self, resource: ResourceKey) -> Result<(), FrameError> {
        let key = self
            .instance_for_resource(&resource)
            .map(|instance| instance.key.clone())
            .ok_or_else(|| FrameError::UnknownPanel(resource.clone()))?;
        if let Some(leaf) = self.instances.get(&key).map(|i| i.leaf)
            && let Some(stage_idx) = self.stage_index_for_leaf(leaf)
        {
            self.stages[stage_idx].maximized_leaf = None;
        }
        self.focus_instance(&key);
        self.sync_facts();
        Ok(())
    }

    pub fn activate_stage(&mut self, stage: StageId) -> bool {
        if self.stage_index(stage).is_none() {
            return false;
        }
        if self.active_stage != stage {
            self.active_stage = stage;
            self.sync_facts();
        }
        true
    }

    pub fn focus_stage_leaf(&mut self, stage: StageId, leaf: LeafId) -> Result<(), FrameError> {
        let stage_idx = self
            .stage_index(stage)
            .ok_or(FrameError::UnknownLeaf(leaf))?;
        if !self.stages[stage_idx].contains_leaf(leaf) {
            return Err(FrameError::UnknownLeaf(leaf));
        }
        self.active_stage = stage;
        if self.stages[stage_idx]
            .maximized_leaf
            .is_some_and(|max| max != leaf)
        {
            self.stages[stage_idx].maximized_leaf = None;
        }
        self.stages[stage_idx].active_leaf = leaf;
        self.sync_facts();
        Ok(())
    }

    pub fn combine_into_split(
        &mut self,
        source: &ResourceKey,
        target: &ResourceKey,
        edge: SplitEdge,
    ) -> Result<LeafId, FrameError> {
        let (src_key, src_leaf, policy) = self
            .instance_for_resource(source)
            .map(|i| (i.key.clone(), i.leaf, i.drag_policy))
            .ok_or_else(|| FrameError::UnknownPanel(source.clone()))?;
        if policy == DragPolicy::Fixed {
            return Err(FrameError::FixedPanel);
        }
        let target_leaf = self
            .instance_for_resource(target)
            .map(|i| i.leaf)
            .ok_or_else(|| FrameError::UnknownPanel(target.clone()))?;
        if source == target {
            return Ok(target_leaf);
        }
        let same_leaf = src_leaf == target_leaf;
        let ratio = if edge.axis() == SplitAxis::Horizontal
            && !same_leaf
            && self
                .stage_for_leaf(target_leaf)
                .and_then(|id| self.stage(id))
                .is_some_and(|s| s.panes.len() == 1)
        {
            DEFAULT_COMPANION_SPLIT_RATIO
        } else {
            0.5
        };
        // Splitting the anchor leaf first also handles moving one tab out of
        // the anchor leaf: the source leaves the original pane and the fresh
        // leaf keeps the anchor's tabs.
        let fresh = self.split_leaf_inner(target_leaf, edge, ratio)?;
        self.move_panel(&src_key, fresh)?;
        Ok(fresh)
    }

    pub fn detach_leaf_to_stage(&mut self, leaf: LeafId) -> Result<StageId, FrameError> {
        let stage_idx = self
            .stage_index_for_leaf(leaf)
            .ok_or(FrameError::UnknownLeaf(leaf))?;
        if self.stages[stage_idx].panes.len() <= 1 {
            let id = self.stages[stage_idx].id;
            self.active_stage = id;
            self.sync_facts();
            return Ok(id);
        }
        let Some(pane) = self.stages[stage_idx].panes.remove(&leaf) else {
            return Err(FrameError::UnknownLeaf(leaf));
        };
        let updated = self.stages[stage_idx]
            .tiling
            .without_leaf(leaf)
            .ok_or(FrameError::UnknownLeaf(leaf))?;
        self.stages[stage_idx].tiling = updated;
        if self.stages[stage_idx].active_leaf == leaf {
            self.stages[stage_idx].active_leaf = self.stages[stage_idx]
                .panes
                .keys()
                .next()
                .copied()
                .unwrap_or(0);
        }
        if self.stages[stage_idx].maximized_leaf == Some(leaf)
            || self.stages[stage_idx].panes.len() <= 1
        {
            self.stages[stage_idx].maximized_leaf = None;
        }
        let new_stage_id = self.next_stage;
        self.next_stage += 1;
        let standalone = StageState {
            id: new_stage_id,
            tiling: TilingNode::Leaf(leaf),
            panes: BTreeMap::from([(leaf, pane)]),
            active_leaf: leaf,
            maximized_leaf: None,
        };
        self.stages.insert(stage_idx + 1, standalone);
        self.active_stage = new_stage_id;
        self.sync_facts();
        Ok(new_stage_id)
    }

    /// Detach `leaf` into a standalone stage placed before or after `target_stage`.
    pub fn detach_leaf_to_stage_near(
        &mut self,
        leaf: LeafId,
        target_stage: StageId,
        after: bool,
    ) -> Result<StageId, FrameError> {
        let new_stage = self.detach_leaf_to_stage(leaf)?;
        let Some(new_idx) = self.stage_index(new_stage) else {
            return Ok(new_stage);
        };
        let entry = self.stages.remove(new_idx);
        let Some(target_idx) = self.stage_index(target_stage) else {
            let insert = new_idx.min(self.stages.len());
            self.stages.insert(insert, entry);
            self.sync_facts();
            return Ok(new_stage);
        };
        let insert = (target_idx + usize::from(after)).min(self.stages.len());
        self.stages.insert(insert, entry);
        self.sync_facts();
        Ok(new_stage)
    }

    pub fn reorder_stages(&mut self, stage: StageId, to_index: usize) -> bool {
        let Some(from_index) = self.stage_index(stage) else {
            return false;
        };
        let len = self.stages.len();
        let target = to_index.min(len);
        let adjusted = if from_index < target {
            target.saturating_sub(1)
        } else {
            target
        }
        .min(len.saturating_sub(1));
        if adjusted == from_index {
            return false;
        }
        let entry = self.stages.remove(from_index);
        self.stages.insert(adjusted, entry);
        self.sync_facts();
        true
    }

    pub fn swap_stage_leaves(&mut self, stage: StageId, first: LeafId, second: LeafId) -> bool {
        let Some(stage_idx) = self.stage_index(stage) else {
            return false;
        };
        if !self.stages[stage_idx].contains_leaf(first)
            || !self.stages[stage_idx].contains_leaf(second)
        {
            return false;
        }
        if !self.stages[stage_idx].tiling.swap_leaves(first, second) {
            return false;
        }
        self.stages[stage_idx].maximized_leaf = None;
        self.stages[stage_idx].active_leaf = first;
        self.active_stage = stage;
        self.sync_facts();
        true
    }

    pub fn reorder_split_leaf(
        &mut self,
        stage: StageId,
        source: LeafId,
        target: LeafId,
        after: bool,
    ) -> bool {
        let Some(stage_idx) = self.stage_index(stage) else {
            return false;
        };
        if source == target
            || !self.stages[stage_idx].contains_leaf(source)
            || !self.stages[stage_idx].contains_leaf(target)
        {
            return false;
        }
        let mut order = self.stages[stage_idx].tiling.leaves();
        order.retain(|leaf| *leaf != source);
        let Some(pos) = order.iter().position(|leaf| *leaf == target) else {
            return false;
        };
        order.insert(pos + usize::from(after), source);
        if !self.stages[stage_idx].tiling.reorder_leaves(&order) {
            return false;
        }
        self.stages[stage_idx].maximized_leaf = None;
        self.stages[stage_idx].active_leaf = source;
        self.active_stage = stage;
        self.sync_facts();
        true
    }

    pub fn show_drawer(&mut self, id: &'static str) -> Result<(), FrameError> {
        if self.registry.drawer(id).is_none() {
            return Err(FrameError::UnknownDrawer(id));
        }
        let resource = ResourceKey::new(id, "drawer");
        let key = self.instance_key(&resource);
        if !self.instances.contains_key(&key) {
            let provider = self
                .registry
                .provider(id)
                .ok_or(FrameError::UnknownKind(id))?;
            let bridge = self.bridge_for(key.clone());
            let instance = provider.instantiate(resource.clone(), bridge);
            let drag_policy = provider.drag_policy();
            self.instances.insert(
                key.clone(),
                Instance {
                    key,
                    leaf: self.active_leaf(),
                    slot: SurfaceSlot::RightDrawer,
                    kind: id,
                    merge: None,
                    drag_policy,
                    close_weight: 100,
                    instance,
                    last_active_seq: 0,
                    last_facts: InstanceFacts::default(),
                },
            );
        }
        self.drawer.active = Some(id);
        self.drawer.last_active = Some(id);
        self.drawer.docked_open = true;
        self.drawer.overlay_open = true;
        self.drawer.closing = false;
        self.drawer.close_seq = self.drawer.close_seq.wrapping_add(1);
        self.sync_facts();
        Ok(())
    }

    /// Begin closing the drawer with a slide-out transition. When not currently
    /// visible (or covered by a main page), disposes instances immediately.
    pub fn begin_close_drawer(&mut self) -> bool {
        if !self.drawer_stage().visible || self.main_page.is_some() {
            self.close_drawer();
            return false;
        }
        self.drawer.docked_open = false;
        self.drawer.overlay_open = false;
        self.drawer.closing = true;
        self.drawer.close_seq = self.drawer.close_seq.wrapping_add(1);
        self.sync_facts();
        true
    }

    /// Finish a deferred close once its slide-out transition completes.
    /// No-op if the drawer was reopened in the meantime.
    pub fn finish_close_drawer(&mut self) {
        if self.drawer.closing {
            self.close_drawer();
        }
    }

    pub fn close_drawer(&mut self) {
        self.drawer.active = None;
        self.drawer.docked_open = false;
        self.drawer.overlay_open = false;
        self.drawer.closing = false;
        self.drawer.reveal = 1.0;
        self.drawer.close_seq = self.drawer.close_seq.wrapping_add(1);
        self.remove_all_drawer_instances();
        self.sync_facts();
    }

    fn remove_all_drawer_instances(&mut self) {
        let closed: Vec<InstanceKey> = self
            .instances
            .values()
            .filter(|instance| instance.slot == SurfaceSlot::RightDrawer)
            .map(|instance| instance.key.clone())
            .collect();
        for key in closed {
            if let Some(instance) = self.instances.remove(&key) {
                instance.instance.on_lifecycle(LifecycleEvent::Disposed);
            }
        }
    }

    pub fn set_drawer_width(&mut self, width: Option<f32>) {
        self.drawer.width = width;
        self.sync_facts();
    }

    pub fn set_drawer_reveal(&mut self, reveal: f32) {
        self.drawer.reveal = reveal.clamp(0.0, 1.0);
        self.sync_facts();
    }

    /// Ask one panel to close. The queue keeps custody of an asynchronous job.
    pub fn request_close(&mut self, key: &InstanceKey) -> Result<(), FrameError> {
        self.request_close_many(std::slice::from_ref(key))
    }

    /// Ask several panels to close as one interaction.
    ///
    /// Each provider is asked once for its aggregate summary, so a group of
    /// running sessions contributes one dialog row, not one per tab.
    pub fn request_close_many(&mut self, keys: &[InstanceKey]) -> Result<(), FrameError> {
        let mut unique: Vec<InstanceKey> = Vec::new();
        for key in keys {
            if !unique.contains(key) {
                unique.push(key.clone());
            }
        }
        let mut pending = Vec::new();
        for key in &unique {
            let instance = self
                .instances
                .get(key)
                .ok_or_else(|| FrameError::UnknownPanel(key.resource.clone()))?;
            pending.push((
                key.clone(),
                instance.kind,
                instance.close_weight,
                instance.instance.close_kind(),
                instance.instance.begin_close(),
            ));
        }

        let mut summaries: BTreeMap<&'static str, Option<ClosePromptItem>> = BTreeMap::new();
        let mut attached: BTreeSet<&'static str> = BTreeSet::new();
        for kind in pending.iter().map(|entry| entry.1).collect::<BTreeSet<_>>() {
            let targets: Vec<&dyn PanelInstance> = pending
                .iter()
                .filter(|entry| entry.1 == kind)
                .filter_map(|entry| self.instances.get(&entry.0))
                .map(|instance| &*instance.instance)
                .collect();
            let summary = self
                .registry
                .provider(kind)
                .and_then(|provider| provider.close_summary(&targets));
            summaries.insert(kind, summary);
        }

        for (key, kind, weight, close_kind, begin) in pending {
            let prompt = match close_kind {
                CloseKind::Direct => None,
                CloseKind::Confirm(mut prompt) | CloseKind::Decide(mut prompt) => {
                    // One provider summary per group, attached to its first
                    // entry; the queue summary merges entries.
                    if attached.insert(kind) {
                        if let Some(item) = summaries.get(&kind).cloned().flatten() {
                            prompt.items = vec![item];
                        }
                    } else {
                        prompt.items.clear();
                    }
                    Some(prompt)
                }
            };
            match begin {
                Err(error) => self.close_errors.push((key, error)),
                Ok(job) if prompt.is_none() && job.is_none() => self.remove_instance(&key),
                Ok(job) => {
                    self.close_queue.push(key, weight, prompt, job);
                }
            }
        }
        Ok(())
    }

    /// Build the confirmation for closing the window or quitting the app.
    ///
    /// Window-level confirmation summarizes the same running/dirty work as a
    /// pane close, but it never removes panels from the frame or layout. Jobs
    /// that only wrap a running process are released unused; only jobs that
    /// own a file save/discard decision are kept so the dialog can resolve
    /// them before the app proceeds.
    pub fn request_window_close_many(
        &mut self,
        keys: &[InstanceKey],
        prompt: ClosePrompt,
    ) -> Result<(), FrameError> {
        let mut unique: Vec<InstanceKey> = Vec::new();
        for key in keys {
            if !unique.contains(key) {
                unique.push(key.clone());
            }
        }
        let mut pending = Vec::new();
        for key in &unique {
            let instance = self
                .instances
                .get(key)
                .ok_or_else(|| FrameError::UnknownPanel(key.resource.clone()))?;
            pending.push((
                key.clone(),
                instance.kind,
                instance.close_weight,
                instance.instance.close_kind(),
                instance.instance.begin_close(),
            ));
        }

        let mut summaries: BTreeMap<&'static str, Option<ClosePromptItem>> = BTreeMap::new();
        let mut attached: BTreeSet<&'static str> = Default::default();
        for kind in pending.iter().map(|entry| entry.1).collect::<BTreeSet<_>>() {
            let targets: Vec<&dyn PanelInstance> = pending
                .iter()
                .filter(|entry| entry.1 == kind)
                .filter_map(|entry| self.instances.get(&entry.0))
                .map(|instance| &*instance.instance)
                .collect();
            let summary = self
                .registry
                .provider(kind)
                .and_then(|provider| provider.close_summary(&targets));
            summaries.insert(kind, summary);
        }

        for (key, kind, weight, close_kind, begin) in pending {
            if matches!(close_kind, CloseKind::Direct) {
                drop(begin);
                continue;
            }
            let mut entry_prompt = prompt.clone();
            if attached.insert(kind)
                && let Some(item) = summaries.get(&kind).cloned().flatten()
            {
                entry_prompt.items.push(item);
            }
            match begin {
                Err(error) => {
                    self.close_errors.push((key.clone(), error));
                    self.close_queue
                        .push_preserving_panel(key, weight, Some(entry_prompt), None);
                }
                Ok(job) => {
                    let keep_job = matches!(close_kind, CloseKind::Decide(_))
                        || job.as_ref().is_some_and(|job| job.needs_decision());
                    let job = if keep_job { job } else { None };
                    self.close_queue
                        .push_preserving_panel(key, weight, Some(entry_prompt), job);
                }
            }
        }
        Ok(())
    }

    pub fn request_close_resource(&mut self, resource: &ResourceKey) -> Result<(), FrameError> {
        let key = self
            .instance_for_resource(resource)
            .map(|instance| instance.key.clone())
            .ok_or_else(|| FrameError::UnknownPanel(resource.clone()))?;
        self.request_close(&key)
    }

    /// Remove every panel bound to `resource` without invoking `begin_close`
    /// or prompting. Idempotent when the panel has already left the frame.
    pub fn retire_resource(&mut self, resource: &ResourceKey) -> Result<(), FrameError> {
        self.retire_resources(std::slice::from_ref(resource))
    }

    /// Atomically remove every panel bound to any resource in `resources`
    /// without invoking `begin_close` or prompting, relocating focus once by
    /// MRU (`last_active_seq`) to avoid intermediate focus thrashing.
    pub fn retire_resources(&mut self, resources: &[ResourceKey]) -> Result<(), FrameError> {
        self.retire_resources_inner(resources, true)
    }

    /// Atomically remove every panel bound to any resource in `resources`
    /// without auto-opening a primary candidate when the workspace becomes empty.
    pub fn retire_resources_without_primary(
        &mut self,
        resources: &[ResourceKey],
    ) -> Result<(), FrameError> {
        self.retire_resources_inner(resources, false)
    }

    fn retire_resources_inner(
        &mut self,
        resources: &[ResourceKey],
        ensure_primary_when_empty: bool,
    ) -> Result<(), FrameError> {
        let retired_set: HashSet<ResourceKey> = resources.iter().cloned().collect();
        if retired_set.is_empty() {
            return Ok(());
        }
        let keys: Vec<InstanceKey> = self
            .instances
            .values()
            .filter(|instance| retired_set.contains(&instance.key.resource))
            .map(|instance| instance.key.clone())
            .collect();
        if keys.is_empty() {
            return Ok(());
        }
        let was_active_retired = {
            let current = self.current_stage();
            current
                .panes
                .get(&current.active_leaf)
                .and_then(|pane| pane.selected.as_ref())
                .is_some_and(|selected| retired_set.contains(selected))
        };
        let mut affected_leaves: HashSet<LeafId> = HashSet::new();
        let mut close_drawer_needed = false;
        for key in keys {
            self.close_queue.retire_target(&key);
            let Some(instance) = self.instances.remove(&key) else {
                continue;
            };
            instance.instance.on_lifecycle(LifecycleEvent::Disposed);
            if let Some(pane) = self.pane_mut(instance.leaf) {
                pane.items.retain(|item| item != &instance.key.resource);
                if pane.selected.as_ref() == Some(&instance.key.resource) {
                    pane.selected = None;
                }
            }
            if instance.slot == SurfaceSlot::RightDrawer
                && self.drawer.active == Some(instance.kind)
            {
                close_drawer_needed = true;
            }
            if self.main_page.as_ref() == Some(&key) {
                self.main_page = None;
            }
            if instance.slot == SurfaceSlot::Tiling {
                affected_leaves.insert(instance.leaf);
            }
        }
        if close_drawer_needed {
            self.drawer.active = None;
            self.drawer.docked_open = false;
            self.drawer.overlay_open = false;
            self.drawer.closing = false;
            self.drawer.reveal = 1.0;
            self.drawer.close_seq = self.drawer.close_seq.wrapping_add(1);
            self.remove_all_drawer_instances();
        }
        // Pick MRU selection for any non-empty affected tiling pane whose selected tab was retired.
        for leaf in &affected_leaves {
            let needs_selected = self
                .pane(*leaf)
                .is_some_and(|pane| !pane.items.is_empty() && pane.selected.is_none());
            if !needs_selected {
                continue;
            }
            let best = self.pane(*leaf).and_then(|pane| {
                pane.items
                    .iter()
                    .enumerate()
                    .max_by_key(|(pos, res)| {
                        let seq = self
                            .instance_for_resource(res)
                            .map_or(0, |inst| inst.last_active_seq);
                        (seq, *pos)
                    })
                    .map(|(_, res)| res.clone())
            });
            if let Some(pane) = self.pane_mut(*leaf) {
                pane.selected = best;
            }
        }
        // Collapse emptied tiling leaves/stages without intermediate sync_facts calls.
        let mut sorted_leaves: Vec<LeafId> = affected_leaves.into_iter().collect();
        sorted_leaves.sort_unstable();
        for leaf in sorted_leaves {
            let Some(stage_idx) = self.stage_index_for_leaf(leaf) else {
                continue;
            };
            if self.stages[stage_idx]
                .panes
                .get(&leaf)
                .is_none_or(|pane| !pane.items.is_empty())
            {
                continue;
            }
            if self.stages[stage_idx].panes.len() <= 1 {
                if self.stages.len() <= 1 {
                    continue;
                }
                let removed = self.stages.remove(stage_idx);
                if self.active_stage == removed.id {
                    let fallback_idx = stage_idx.min(self.stages.len() - 1);
                    self.active_stage = self.stages[fallback_idx].id;
                }
                continue;
            }
            let stage = &mut self.stages[stage_idx];
            if let Some(tiling) = stage.tiling.without_leaf(leaf) {
                stage.tiling = tiling;
                stage.panes.remove(&leaf);
                if stage.active_leaf == leaf {
                    stage.active_leaf = stage.panes.keys().next().copied().unwrap_or(0);
                }
                if stage.maximized_leaf == Some(leaf) || stage.panes.len() <= 1 {
                    stage.maximized_leaf = None;
                }
            }
        }
        let active_has_selection = {
            let current = self.current_stage();
            current
                .panes
                .get(&current.active_leaf)
                .and_then(|pane| pane.selected.as_ref())
                .is_some()
        };
        if was_active_retired || !active_has_selection {
            let target = self
                .instances
                .values()
                .filter(|inst| inst.slot == SurfaceSlot::Tiling)
                .filter_map(|inst| {
                    let stage_idx = self.stage_index_for_leaf(inst.leaf)?;
                    Some((
                        inst.last_active_seq,
                        stage_idx,
                        inst.leaf,
                        inst.key.resource.clone(),
                    ))
                })
                .max_by(|a, b| {
                    a.0.cmp(&b.0)
                        .then_with(|| a.1.cmp(&b.1))
                        .then_with(|| a.2.cmp(&b.2))
                        .then_with(|| a.3.cmp(&b.3))
                });
            if let Some((_, stage_idx, leaf, resource)) = target {
                let stage = &mut self.stages[stage_idx];
                if stage.maximized_leaf.is_some_and(|max| max != leaf) {
                    stage.maximized_leaf = None;
                }
                if let Some(pane) = stage.panes.get_mut(&leaf) {
                    pane.select(&resource);
                }
                stage.active_leaf = leaf;
                self.active_stage = stage.id;
            } else if ensure_primary_when_empty {
                let leaf = self.active_leaf();
                let _ = self.ensure_primary_except_set(leaf, &retired_set);
            }
        }
        self.sync_facts();
        Ok(())
    }

    /// Run the mutations the user confirmed.
    pub fn confirm_close(&mut self) {
        self.close_queue.confirm();
        self.poll_close();
    }

    /// Answer a save/discard/keep prompt.
    pub fn decide_close(&mut self, decision: CloseDecision) {
        self.close_queue.decide(decision);
        self.poll_close();
    }

    pub fn cancel_close(&mut self) {
        self.close_queue.cancel();
        self.poll_close();
    }

    /// Poll running close jobs; settled targets leave the frame unless this
    /// queue entry was a window-level confirmation preserving the panel.
    pub fn poll_close(&mut self) -> Vec<CloseOutcome> {
        let detailed = self.close_queue.poll_detailed();
        let mut outcomes = Vec::with_capacity(detailed.len());
        for (outcome, remove_panel) in detailed {
            match &outcome {
                CloseOutcome::Closed(key) if remove_panel => {
                    self.remove_instance(key);
                }
                CloseOutcome::Closed(_) | CloseOutcome::Cancelled(_) => {}
                CloseOutcome::Failed(key, error) => {
                    self.close_errors.push((key.clone(), error.clone()));
                }
            }
            outcomes.push(outcome);
        }
        outcomes
    }

    fn remove_instance(&mut self, key: &InstanceKey) {
        let Some(instance) = self.instances.remove(key) else {
            return;
        };
        instance.instance.on_lifecycle(LifecycleEvent::Disposed);
        if let Some(pane) = self.pane_mut(instance.leaf) {
            pane.remove(&instance.key.resource);
        }
        if instance.slot == SurfaceSlot::RightDrawer && self.drawer.active == Some(instance.kind) {
            self.close_drawer();
        }
        if self.main_page.as_ref() == Some(key) {
            self.main_page = None;
        }
        let leaf = instance.leaf;
        if instance.slot == SurfaceSlot::Tiling && !self.collapse_leaf(leaf) {
            let _ = self.ensure_primary_except(leaf, Some(&key.resource));
        }
        self.sync_facts();
    }

    pub fn take_toasts(&mut self) -> Vec<(UiText, FeedbackLevel)> {
        std::mem::take(&mut self.toasts)
    }

    pub fn take_modals(&mut self) -> Vec<ModalRequest> {
        std::mem::take(&mut self.modals)
    }

    pub fn take_reconnect_request(&mut self) -> bool {
        std::mem::take(&mut self.reconnect_requested)
    }

    pub fn take_workspace_switch(&mut self) -> Option<String> {
        self.pending_workspace.take()
    }

    /// Apply every command plugins queued since the last drain.
    /// Drains queued host commands as raw commands for a host adapter that
    /// renders its own surface (for example the TSX shell).
    pub fn drain_host_commands(&mut self) -> Vec<HostCommand> {
        let queued = std::mem::take(&mut *self.commands.borrow_mut());
        queued.into_iter().map(|entry| entry.command).collect()
    }

    pub fn drain_commands(&mut self) -> Vec<Result<(), FrameError>> {
        self.drain_commands_with_navigation().0
    }

    /// Apply queued commands while coalescing consecutive background retirement
    /// commands into a single atomic pass. Returns `(results, has_user_command)`.
    pub fn drain_commands_with_navigation(&mut self) -> (Vec<Result<(), FrameError>>, bool) {
        let mut results = Vec::new();
        let mut has_user_command = false;
        for _ in 0..16 {
            let queued: Vec<QueuedCommand> = self.commands.borrow_mut().drain(..).collect();
            if queued.is_empty() {
                break;
            }
            let mut retire_batch: Vec<ResourceKey> = Vec::new();
            let mut retire_count = 0_usize;
            for queued in queued {
                if let Some(source) = &queued.source
                    && !self.instances.contains_key(source)
                {
                    continue;
                }
                match queued.command {
                    HostCommand::RetirePanel(resource) => {
                        retire_batch.push(resource);
                        retire_count += 1;
                    }
                    HostCommand::RetirePanels(resources) => {
                        retire_batch.extend(resources);
                        retire_count += 1;
                    }
                    command => {
                        if !retire_batch.is_empty() {
                            let res = self.retire_resources(&retire_batch);
                            retire_batch.clear();
                            for _ in 0..retire_count {
                                results.push(res.clone());
                            }
                            retire_count = 0;
                        }
                        if !command.is_background_sync() {
                            has_user_command = true;
                        }
                        results.push(self.apply_command(queued.source.as_ref(), command));
                    }
                }
            }
            if !retire_batch.is_empty() {
                let res = self.retire_resources(&retire_batch);
                for _ in 0..retire_count {
                    results.push(res.clone());
                }
            }
        }
        self.sync_facts();
        (results, has_user_command)
    }

    pub fn apply_command(
        &mut self,
        source: Option<&InstanceKey>,
        command: HostCommand,
    ) -> Result<(), FrameError> {
        match command {
            HostCommand::OpenPanel {
                slot,
                resource,
                placement,
            } => self.open_panel(slot, resource, placement).map(|_| ()),
            HostCommand::SendToPanel {
                resource,
                action,
                payload,
            } => {
                let keys: Vec<InstanceKey> = self
                    .instances
                    .values()
                    .filter(|instance| instance.key.resource == resource)
                    .map(|instance| instance.key.clone())
                    .collect();
                if keys.is_empty() {
                    return Err(FrameError::UnknownPanel(resource));
                }
                for key in keys {
                    if let Some(instance) = self.instances.get(&key) {
                        instance.instance.handle_action(&action, &payload);
                    }
                }
                Ok(())
            }
            HostCommand::FocusPanel(resource) => self.focus_resource(&resource),
            HostCommand::ContentFocus(resource) => self.content_focus(&resource),
            HostCommand::ClosePanel(resource) => self.request_close_resource(&resource),
            HostCommand::RetirePanel(resource) => self.retire_resource(&resource),
            HostCommand::RetirePanels(resources) => self.retire_resources(&resources),
            HostCommand::SplitLeaf { leaf, axis } => self.split_leaf(leaf, axis).map(|_| ()),
            HostCommand::ToggleMaximizeLeaf(leaf) => {
                self.toggle_maximize(leaf);
                Ok(())
            }
            HostCommand::RestoreTucked(resource) => self.restore_tucked(resource),
            HostCommand::ActivateStage(stage) => {
                self.activate_stage(stage);
                Ok(())
            }
            HostCommand::FocusStageLeaf { stage, leaf } => self.focus_stage_leaf(stage, leaf),
            HostCommand::CombineIntoSplit {
                source,
                target,
                edge,
            } => self.combine_into_split(&source, &target, edge).map(|_| ()),
            HostCommand::DetachLeafToStage(leaf) => self.detach_leaf_to_stage(leaf).map(|_| ()),
            HostCommand::DetachLeafToStageNear {
                leaf,
                target_stage,
                after,
            } => self
                .detach_leaf_to_stage_near(leaf, target_stage, after)
                .map(|_| ()),
            HostCommand::ReorderStages { stage, to_index } => {
                self.reorder_stages(stage, to_index);
                Ok(())
            }
            HostCommand::SwapStageLeaves {
                stage,
                first,
                second,
            } => {
                self.swap_stage_leaves(stage, first, second);
                Ok(())
            }
            HostCommand::ReorderSplitLeaf {
                stage,
                source,
                target,
                after,
            } => {
                self.reorder_split_leaf(stage, source, target, after);
                Ok(())
            }
            HostCommand::CloseOtherPanels(resource) => self.close_other_panels(&resource),
            HostCommand::CloseLeaf(leaf) => self.close_leaf(leaf),
            HostCommand::FocusLeaf(leaf) => self.focus_leaf(leaf),
            HostCommand::InvokeAddMenu {
                kind,
                id,
                placement,
            } => {
                if let PlacementHint::Leaf(leaf) = placement {
                    let _ = self.focus_leaf(leaf);
                }
                if let Some(provider) = self.registry.provider(kind) {
                    provider.invoke_add_menu(id, placement, self.host_bridge());
                }
                Ok(())
            }
            HostCommand::ResizeSplit { index, ratio } => {
                self.set_split_ratio(index, ratio);
                Ok(())
            }
            HostCommand::ResetSplit(index) => {
                self.set_split_ratio(index, 0.5);
                Ok(())
            }
            HostCommand::FlipSplitAxis(index) => {
                self.flip_split_axis(index);
                Ok(())
            }
            HostCommand::SwapSplitChildren(index) => {
                self.swap_split_children(index);
                Ok(())
            }
            HostCommand::EqualizeSplits => {
                self.equalize_splits();
                Ok(())
            }
            HostCommand::BeginTabDrag(resource) => {
                let key = self
                    .instance_for_resource(&resource)
                    .map(|instance| instance.key.clone())
                    .ok_or(FrameError::UnknownPanel(resource))?;
                self.begin_drag(&key)
            }
            HostCommand::UpdateTabDrag(pointer) => {
                self.update_drag(pointer);
                Ok(())
            }
            HostCommand::FinishTabDrag => self.finish_drag().map(|_| ()),
            HostCommand::CancelTabDrag => {
                self.cancel_drag();
                Ok(())
            }
            HostCommand::ShowDrawer(id) => self.show_drawer(id),
            HostCommand::CloseDrawer => {
                self.begin_close_drawer();
                Ok(())
            }
            HostCommand::FinishCloseDrawer => {
                self.finish_close_drawer();
                Ok(())
            }
            HostCommand::ResizeDrawer(width) => {
                if width.is_finite() {
                    self.set_drawer_width(Some(width));
                }
                Ok(())
            }
            HostCommand::ToggleMaximizeSelf => {
                let leaf = source
                    .and_then(|key| self.instances.get(key))
                    .map(|instance| instance.leaf)
                    .unwrap_or_else(|| self.active_leaf());
                self.toggle_maximize(leaf);
                Ok(())
            }
            HostCommand::CloseSelf => {
                let key = source
                    .cloned()
                    .ok_or_else(|| FrameError::UnknownPanel(ResourceKey::new("frame", "self")))?;
                self.request_close(&key)
            }
            HostCommand::SwitchWorkspace(workspace) => {
                self.pending_workspace = Some(workspace);
                Ok(())
            }
            HostCommand::ShowToast { message, level } => {
                self.toasts.push((message, level));
                Ok(())
            }
            HostCommand::RequestModal(request) => {
                self.modals.push(request);
                Ok(())
            }
            HostCommand::RequestReconnect => {
                self.reconnect_requested = true;
                Ok(())
            }
        }
    }

    /// Dispatch a command as if one instance had sent it.
    pub fn dispatch_from(
        &mut self,
        source: Option<&InstanceKey>,
        command: HostCommand,
    ) -> Result<(), FrameError> {
        self.apply_command(source, command)
    }

    /// A `'static` sink over this frame's command queue, for rendered
    /// controls that cannot borrow the frame.
    pub fn command_sink(&self) -> Rc<dyn Fn(HostCommand)> {
        let commands = self.commands.clone();
        let wake = self.services.command_wake.clone();
        Rc::new(move |command| {
            commands.borrow_mut().push(QueuedCommand {
                source: None,
                command,
            });
            if let Some(wake) = &wake {
                wake();
            }
        })
    }

    /// Replace all stages in the frame cleanly; used by persistence after validation.
    pub(crate) fn reset_stages(&mut self, stages: Vec<StageState>, active_stage: StageId) {
        self.drag.cancel();
        self.commands.borrow_mut().clear();
        let existing: Vec<Instance> = std::mem::take(&mut self.instances).into_values().collect();
        for instance in existing {
            instance.instance.on_lifecycle(LifecycleEvent::Disposed);
        }
        self.stages = if stages.is_empty() {
            vec![StageState::single(0, 0)]
        } else {
            stages
        };
        self.active_stage = if self.stage_index(active_stage).is_some() {
            active_stage
        } else {
            self.stages[0].id
        };
        self.next_stage = self.stages.iter().map(|stage| stage.id).max().unwrap_or(0) + 1;
        self.next_leaf = self
            .stages
            .iter()
            .flat_map(|stage| stage.panes.keys().copied())
            .max()
            .unwrap_or(0)
            + 1;
        self.persisted_labels.clear();
        self.main_page = None;
        self.close_queue = CloseQueue::new();
        self.close_errors.clear();
        self.drawer = DrawerState::default();
        self.layout_generation = self.layout_generation.wrapping_add(1);
        self.toasts.clear();
        self.modals.clear();
        self.pending_workspace = None;
        self.sync_facts();
    }

    /// Stage the labels restored from one persisted document before the
    /// document's panels are instantiated.
    pub(crate) fn set_persisted_labels(&mut self, labels: BTreeMap<ResourceKey, String>) {
        self.persisted_labels = labels;
    }

    /// Create one instance bound to an existing leaf without touching the
    /// pane's tab list; persistence restores the list separately.
    pub(crate) fn instantiate_at(
        &mut self,
        resource: &ResourceKey,
        leaf: LeafId,
    ) -> Result<InstanceKey, FrameError> {
        let key = self.instance_key(resource);
        if self.instances.contains_key(&key) {
            return Ok(key);
        }
        let provider = self
            .registry
            .provider(resource.kind)
            .ok_or(FrameError::UnknownKind(resource.kind))?;
        let descriptor = provider.descriptor();
        let merge = provider.merge_key(resource);
        let drag_policy = provider.drag_policy();
        let bridge = self.bridge_for(key.clone()).with_restored(true);
        let instance = provider.instantiate(resource.clone(), bridge);
        self.instances.insert(
            key.clone(),
            Instance {
                key: key.clone(),
                leaf,
                slot: descriptor.slot,
                kind: descriptor.kind,
                merge,
                drag_policy,
                close_weight: descriptor.close_order_weight,
                instance,
                last_active_seq: 0,
                last_facts: InstanceFacts::default(),
            },
        );
        Ok(key)
    }

    pub(crate) fn set_pane(
        &mut self,
        leaf: LeafId,
        items: Vec<ResourceKey>,
        selected: Option<ResourceKey>,
    ) {
        if let Some(pane) = self.pane_mut(leaf) {
            pane.selected = selected.filter(|selected| items.contains(selected));
            pane.items = items;
            if pane.selected.is_none() {
                pane.selected = pane.items.first().cloned();
            }
        }
        self.sync_facts();
    }

    pub(crate) fn set_drawer_state(&mut self, drawer: DrawerState) {
        self.drawer = drawer;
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

fn sanitize_rect([x, y, width, height]: [f32; 4]) -> [f32; 4] {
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
