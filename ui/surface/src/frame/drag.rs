//! Drag coordination: where a dragged instance would land, and applying it
//! without changing instance identity.

use std::collections::BTreeMap;

use octarium_ui_kit::design::dimension;

use crate::{
    frame::state::{DIVIDER_GAP, FrameError, FrameState, LeafId, SplitAxis, TilingNode},
    plugin::InstanceKey,
};

/// Which edge of a target leaf a split drop creates the new pane on.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SplitEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl SplitEdge {
    pub fn axis(self) -> SplitAxis {
        match self {
            Self::Left | Self::Right => SplitAxis::Horizontal,
            Self::Top | Self::Bottom => SplitAxis::Vertical,
        }
    }

    /// Whether the new leaf sits before the target leaf in tree order.
    pub fn before(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

/// What the pointer currently means.
#[derive(Clone, Debug, PartialEq)]
pub enum DragTarget {
    /// Insert as a tab in this leaf.
    Tab { leaf: LeafId },
    /// Swap two single-tab leaves in place.
    Swap { leaf: LeafId },
    /// Split this leaf on the named edge.
    Split { leaf: LeafId, edge: SplitEdge },
    /// Split the full tiling root along a global outer edge.
    GlobalSplit { edge: SplitEdge },
}

/// Non-destructive live preview projected onto the stage while dragging.
#[derive(Clone, Debug, PartialEq)]
pub struct DragPreview {
    pub leaf_rects: BTreeMap<LeafId, [f32; 4]>,
    pub drop_well: [f32; 4],
    pub cut_seam: Option<[f32; 4]>,
    pub hide_source_leaf: bool,
}

/// One drag in flight, snapped against the frozen geometry captured at drag start.
#[derive(Clone, Debug, PartialEq)]
pub struct DragState {
    pub source: InstanceKey,
    pub source_leaf: LeafId,
    pub pointer: [f32; 2],
    pub target: Option<DragTarget>,
    pub preview: Option<DragPreview>,
    viewport: [f32; 4],
    base_tiling: TilingNode,
    base_rects: BTreeMap<LeafId, [f32; 4]>,
    single_tab_source: bool,
}

/// The frame's drag coordinator.
#[derive(Default)]
pub struct DragCoordinator {
    active: Option<DragState>,
}

const GLOBAL_EDGE_BAND: f32 = 26.0;
const CUT_SEAM_THICKNESS: f32 = 3.0;
const PREVIEW_LEAF_ID: LeafId = u64::MAX;
pub const DRAG_GHOST_HANDLE_HEIGHT: f32 = dimension::COMPOSER_ACTION;

/// Anchored geometry for a lifted floating card ghost whose handle stays
/// pinned under the grabbed pointer coordinate.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragAnchor {
    pub width: f32,
    pub height: f32,
    pub handle_width: f32,
    pub anchor_x: f32,
    pub anchor_y: f32,
}

impl DragAnchor {
    /// Anchor a tab drag ghost to the exact point where the user grabbed the tab.
    pub fn for_tab(
        card_rect: [f32; 4],
        tab_page_rect: Option<[f32; 4]>,
        grab_page: [f32; 2],
        lane_page_origin: [f32; 2],
    ) -> Self {
        let width = (card_rect[2] * 0.62).clamp(240.0, 380.0);
        let height = (card_rect[3] * 0.44).clamp(140.0, 220.0);
        let pad_x = dimension::TAB_INSET_Y;
        let handle_top = ((dimension::PANE_HEADER - DRAG_GHOST_HANDLE_HEIGHT) * 0.5).max(2.0);
        let max_handle_w = (width - 2.0 * pad_x).max(112.0);
        let (handle_width, anchor_x, anchor_y) = if let Some([tx, ty, tw, th]) = tab_page_rect {
            let handle_width = tw.clamp(112.0, max_handle_w);
            let grab_x = (grab_page[0] - tx).clamp(10.0, (handle_width - 10.0).max(10.0));
            let grab_y =
                (grab_page[1] - ty).clamp(6.0, (th.min(DRAG_GHOST_HANDLE_HEIGHT) - 6.0).max(6.0));
            (handle_width, pad_x + grab_x, handle_top + grab_y)
        } else {
            let handle_width = max_handle_w.min(200.0);
            let stage_x = grab_page[0] - lane_page_origin[0];
            let stage_y = grab_page[1] - lane_page_origin[1];
            let anchor_x =
                (stage_x - card_rect[0]).clamp(pad_x + 12.0, (pad_x + handle_width - 12.0).max(pad_x + 12.0));
            let anchor_y = (stage_y - card_rect[1])
                .clamp(handle_top + 6.0, handle_top + DRAG_GHOST_HANDLE_HEIGHT - 6.0);
            (handle_width, anchor_x, anchor_y)
        };
        Self {
            width,
            height,
            handle_width,
            anchor_x,
            anchor_y,
        }
    }

    /// Anchor a pane header drag ghost where the user grabbed the card header bar.
    pub fn for_header(
        card_rect: [f32; 4],
        grab_page: [f32; 2],
        lane_page_origin: [f32; 2],
    ) -> Self {
        let width = (card_rect[2] * 0.62).clamp(240.0, 380.0);
        let height = (card_rect[3] * 0.44).clamp(140.0, 220.0);
        let pad_x = dimension::TAB_INSET_Y;
        let handle_width = (width - 2.0 * pad_x).clamp(120.0, 220.0);
        let stage_x = grab_page[0] - lane_page_origin[0];
        let stage_y = grab_page[1] - lane_page_origin[1];
        let anchor_x = (stage_x - card_rect[0]).clamp(24.0, (width - 24.0).max(24.0));
        let anchor_y =
            (stage_y - card_rect[1]).clamp(8.0, (dimension::PANE_HEADER - 8.0).max(8.0));
        Self {
            width,
            height,
            handle_width,
            anchor_x,
            anchor_y,
        }
    }

    /// Top-left offset of the ghost relative to the stage origin so the handle
    /// stays pinned pixel-for-pixel at `pointer_page`.
    pub fn ghost_origin(self, pointer_page: [f32; 2], lane_page_origin: [f32; 2]) -> [f32; 2] {
        let stage_x = pointer_page[0] - lane_page_origin[0];
        let stage_y = pointer_page[1] - lane_page_origin[1];
        [stage_x - self.anchor_x, stage_y - self.anchor_y]
    }
}

impl DragCoordinator {
    pub fn begin(
        &mut self,
        source: InstanceKey,
        source_leaf: LeafId,
        viewport: [f32; 4],
        base_tiling: TilingNode,
        base_rects: BTreeMap<LeafId, [f32; 4]>,
        single_tab_source: bool,
    ) {
        self.active = Some(DragState {
            source,
            source_leaf,
            pointer: [0.0, 0.0],
            target: None,
            preview: None,
            viewport,
            base_tiling,
            base_rects,
            single_tab_source,
        });
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn state(&self) -> Option<&DragState> {
        self.active.as_ref()
    }

    pub fn live_preview(&self) -> Option<&DragPreview> {
        self.active.as_ref()?.preview.as_ref()
    }

    pub fn cancel(&mut self) {
        self.active = None;
    }

    /// Inspect the target at `pointer` without mutating drag state.
    pub fn resolve_target_at(&self, pointer: [f32; 2]) -> Option<DragTarget> {
        let state = self.active.as_ref()?;
        resolve_target(state, pointer, state.source_leaf)
    }

    /// Resolve the pointer against the frozen base rectangles captured at drag start.
    /// Returns `true` only when the drop target changes (so callers skip redundant
    /// full-tree fact syncs when the cursor moves inside the same zone).
    ///
    /// - Outer edges touching >= 2 leaves activate `DragTarget::GlobalSplit`.
    /// - Leaf 25% border bands activate `DragTarget::Split`.
    /// - Header strips & centers merge into another leaf as `DragTarget::Tab`.
    pub fn update(&mut self, pointer: [f32; 2]) -> bool {
        let Some(state) = &mut self.active else {
            return false;
        };
        state.pointer = pointer;
        let source_leaf = state.source_leaf;
        let next_target = resolve_target(state, pointer, source_leaf);
        if state.target == next_target && state.preview.is_some() == next_target.is_some() {
            return false;
        }
        state.target = next_target;
        state.preview = simulate_preview(state);
        true
    }

    /// The rect a drop would affect, for the drag preview.
    pub fn preview(&self, _frame: &FrameState) -> Option<[f32; 4]> {
        self.live_preview().map(|preview| preview.drop_well)
    }

    /// Apply the drop. Returns whether anything moved.
    pub fn finish(&mut self, frame: &mut FrameState) -> Result<bool, FrameError> {
        let Some(state) = self.active.take() else {
            return Ok(false);
        };
        let Some(target) = state.target else {
            return Ok(false);
        };
        match target {
            DragTarget::Tab { leaf } => {
                frame.move_panel(&state.source, leaf)?;
                Ok(true)
            }
            DragTarget::Swap { leaf } => {
                frame.swap_leaves(state.source_leaf, leaf)?;
                let _ = frame.focus_leaf(state.source_leaf);
                Ok(true)
            }
            DragTarget::Split { leaf, edge } => {
                let target = frame.split_leaf_edge(leaf, edge)?;
                frame.move_panel(&state.source, target)?;
                Ok(true)
            }
            DragTarget::GlobalSplit { edge } => {
                let target = frame.split_root_edge(edge);
                frame.move_panel(&state.source, target)?;
                Ok(true)
            }
        }
    }
}

fn edge_touches_multiple_leaves(
    rects: &BTreeMap<LeafId, [f32; 4]>,
    viewport: [f32; 4],
    edge: SplitEdge,
    exclude: Option<LeafId>,
) -> bool {
    if rects.len() < 2 {
        return false;
    }
    let [vx, vy, vw, vh] = viewport;
    let eps = 2.0;
    let count = rects
        .iter()
        .filter(|(leaf, _)| Some(**leaf) != exclude)
        .filter(|(_, [x, y, w, h])| match edge {
            SplitEdge::Left => (*x - vx).abs() <= eps,
            SplitEdge::Right => ((*x + *w) - (vx + vw)).abs() <= eps,
            SplitEdge::Top => (*y - vy).abs() <= eps,
            SplitEdge::Bottom => ((*y + *h) - (vy + vh)).abs() <= eps,
        })
        .count();
    count >= 2
}

fn resolve_target(state: &DragState, pointer: [f32; 2], source_leaf: LeafId) -> Option<DragTarget> {
    let [vx, vy, vw, vh] = state.viewport;
    let in_stage = pointer[0] >= vx
        && pointer[0] <= vx + vw
        && pointer[1] >= vy
        && pointer[1] <= vy + vh;
    if in_stage && state.base_rects.len() >= 2 {
        let band = GLOBAL_EDGE_BAND.min(vw * 0.14).min(vh * 0.14);
        let candidates = [
            (pointer[0] - vx, SplitEdge::Left),
            (vx + vw - pointer[0], SplitEdge::Right),
            (pointer[1] - vy, SplitEdge::Top),
            (vy + vh - pointer[1], SplitEdge::Bottom),
        ];
        let exclude = state.single_tab_source.then_some(source_leaf);
        if let Some((dist, edge)) = candidates
            .into_iter()
            .filter(|(d, edge)| {
                let limit = if *edge == SplitEdge::Top {
                    band.min(10.0)
                } else {
                    band
                };
                *d <= limit
                    && edge_touches_multiple_leaves(&state.base_rects, state.viewport, *edge, exclude)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
        {
            let _ = dist;
            return Some(DragTarget::GlobalSplit { edge });
        }
    }

    let hit = state
        .base_rects
        .iter()
        .find(|(_, rect)| {
            let [x, y, width, height] = **rect;
            pointer[0] >= x
                && pointer[0] <= x + width
                && pointer[1] >= y
                && pointer[1] <= y + height
        })
        .map(|(leaf, rect)| (*leaf, *rect));

    hit.and_then(|(leaf, [x, y, width, height])| {
        if pointer[1] < y + dimension::PANE_HEADER {
            if leaf == source_leaf {
                return None;
            }
            if state.base_rects.len() == 2 || state.single_tab_source {
                return Some(DragTarget::Swap { leaf });
            }
            return Some(DragTarget::Tab { leaf });
        }
        let content_y = y + dimension::PANE_HEADER;
        let content_h = (height - dimension::PANE_HEADER).max(0.0);
        if width <= 0.0 || content_h <= 0.0 {
            return None;
        }
        let local_x = pointer[0] - x;
        let local_y = pointer[1] - content_y;
        let distances = [
            (local_x / width, SplitEdge::Left),
            ((width - local_x) / width, SplitEdge::Right),
            (local_y / content_h, SplitEdge::Top),
            ((content_h - local_y) / content_h, SplitEdge::Bottom),
        ];
        let (distance, edge) = distances.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
        if distance > 0.25 {
            return (leaf != source_leaf).then_some(DragTarget::Tab { leaf });
        }
        Some(DragTarget::Split { leaf, edge })
    })
}

fn seam_for_edge(drop_well: [f32; 4], edge: SplitEdge) -> [f32; 4] {
    let [x, y, w, h] = drop_well;
    let half_gap = DIVIDER_GAP * 0.5;
    let half_seam = CUT_SEAM_THICKNESS * 0.5;
    match edge {
        SplitEdge::Left => [x + w + half_gap - half_seam, y, CUT_SEAM_THICKNESS, h],
        SplitEdge::Right => [x - half_gap - half_seam, y, CUT_SEAM_THICKNESS, h],
        SplitEdge::Top => [x, y + h + half_gap - half_seam, w, CUT_SEAM_THICKNESS],
        SplitEdge::Bottom => [x, y - half_gap - half_seam, w, CUT_SEAM_THICKNESS],
    }
}

fn simulate_preview(state: &DragState) -> Option<DragPreview> {
    let target = state.target.as_ref()?;
    match *target {
        DragTarget::Tab { leaf } => {
            let [x, y, width, height] = *state.base_rects.get(&leaf)?;
            Some(DragPreview {
                leaf_rects: state.base_rects.clone(),
                drop_well: [
                    x,
                    y + dimension::PANE_HEADER,
                    width.max(0.0),
                    (height - dimension::PANE_HEADER).max(0.0),
                ],
                cut_seam: None,
                hide_source_leaf: false,
            })
        }
        DragTarget::Swap { leaf } => {
            let mut sim = state.base_tiling.clone();
            sim.swap_leaves(state.source_leaf, leaf);
            let mut leaf_rects = sim.rects(state.viewport, DIVIDER_GAP);
            let drop_well = leaf_rects.remove(&state.source_leaf)?;
            Some(DragPreview {
                leaf_rects,
                drop_well,
                cut_seam: None,
                hide_source_leaf: true,
            })
        }
        DragTarget::Split { leaf, edge } => {
            let collapsing_source = state.single_tab_source && leaf != state.source_leaf;
            let mut sim = if collapsing_source {
                state
                    .base_tiling
                    .without_leaf(state.source_leaf)
                    .unwrap_or_else(|| state.base_tiling.clone())
            } else {
                state.base_tiling.clone()
            };
            let replacement = {
                let (first, second) = if edge.before() {
                    (TilingNode::Leaf(PREVIEW_LEAF_ID), TilingNode::Leaf(leaf))
                } else {
                    (TilingNode::Leaf(leaf), TilingNode::Leaf(PREVIEW_LEAF_ID))
                };
                TilingNode::Split {
                    axis: edge.axis(),
                    ratio: 0.5,
                    first: Box::new(first),
                    second: Box::new(second),
                }
            };
            sim.replace_leaf(leaf, replacement);
            let mut leaf_rects = sim.rects(state.viewport, DIVIDER_GAP);
            let drop_well = leaf_rects.remove(&PREVIEW_LEAF_ID)?;
            let cut_seam = Some(seam_for_edge(drop_well, edge));
            Some(DragPreview {
                leaf_rects,
                drop_well,
                cut_seam,
                hide_source_leaf: collapsing_source,
            })
        }
        DragTarget::GlobalSplit { edge } => {
            let mut sim = if state.single_tab_source {
                state
                    .base_tiling
                    .without_leaf(state.source_leaf)
                    .unwrap_or_else(|| state.base_tiling.clone())
            } else {
                state.base_tiling.clone()
            };
            sim.wrap_root(edge, PREVIEW_LEAF_ID, 0.5);
            let mut leaf_rects = sim.rects(state.viewport, DIVIDER_GAP);
            let drop_well = leaf_rects.remove(&PREVIEW_LEAF_ID)?;
            let cut_seam = Some(seam_for_edge(drop_well, edge));
            Some(DragPreview {
                leaf_rects,
                drop_well,
                cut_seam,
                hide_source_leaf: state.single_tab_source,
            })
        }
    }
}

/// The ordered tabs of one header, captured across a drag.
#[derive(Clone, Debug, PartialEq)]
pub struct TabOrder<T> {
    pub items: Vec<T>,
    pub selected: Option<T>,
}

impl<T> Default for TabOrder<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            selected: None,
        }
    }
}

impl<T: Clone + PartialEq> TabOrder<T> {
    /// Remove the dragged tab and return its old index.
    ///
    /// The host's current selection picks the fallback: `selected` may still
    /// hold the selection from before the host switched tabs.
    pub fn remove_dragged(&mut self, item: &T, current: Option<&T>) -> Option<usize> {
        let index = self.items.iter().position(|known| known == item)?;
        self.items.retain(|known| known != item);
        if current == Some(item) {
            self.selected = self.items.last().cloned();
        } else if self.selected.as_ref() == Some(item) {
            self.selected = None;
        }
        Some(index)
    }

    /// Drop indices describe the header before removal. Only a same-header
    /// move adjusts the index for the removed tab.
    pub fn insert_dragged(
        &mut self,
        item: T,
        index: Option<usize>,
        from_same_header: Option<usize>,
    ) {
        let index = index.map_or(self.items.len(), |index| {
            index - usize::from(from_same_header.is_some_and(|from| from < index))
        });
        self.items.insert(index.min(self.items.len()), item.clone());
        self.selected = Some(item);
    }
}

#[cfg(test)]
mod tests {
    use super::TabOrder;

    #[test]
    fn a_dragged_tab_leaves_and_reenters_at_the_drop_index() {
        let mut order = TabOrder {
            items: vec!["a", "b", "c"],
            selected: Some("b"),
        };

        let index = order.remove_dragged(&"b", Some(&"b")).unwrap();
        assert_eq!(index, 1);
        assert_eq!(order.items, ["a", "c"]);
        assert_eq!(order.selected, Some("c"), "fallback is the last tab");

        // Same header: dropping before index 2 accounts for the removal.
        order.insert_dragged("b", Some(2), Some(1));
        assert_eq!(order.items, ["a", "b", "c"]);
        assert_eq!(order.selected, Some("b"));
    }

    #[test]
    fn a_cross_header_drag_keeps_the_reported_index() {
        let mut order = TabOrder {
            items: vec!["a"],
            selected: None,
        };
        order.insert_dragged("x", Some(1), None);
        assert_eq!(order.items, ["a", "x"]);
        order.insert_dragged("y", Some(99), None);
        assert_eq!(order.items, ["a", "x", "y"], "an overshoot clamps");
    }
}
