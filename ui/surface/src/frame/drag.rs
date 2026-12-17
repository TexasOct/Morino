//! Drag coordination: where a dragged instance would land, and applying it
//! without changing instance identity.

use std::collections::BTreeMap;

use octarium_ui_kit::design::dimension;

use crate::{
    frame::{
        stage::StageId,
        state::{DIVIDER_GAP, FrameError, FrameState, LeafId, SplitAxis, TilingNode},
    },
    plugin::{InstanceKey, ResourceKey},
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

/// Measured lane-relative geometry for one stage chip in the top tab strip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TopStripStageRect {
    pub stage_id: StageId,
    pub rect: [f32; 4],
    pub single_resource: Option<ResourceKey>,
    pub leaf_rects: Vec<(LeafId, [f32; 4])>,
}

/// Measured lane-relative hit boxes for the top tab strip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TopStripGeometry {
    pub strip_rect: Option<[f32; 4]>,
    pub stages: Vec<TopStripStageRect>,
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
    /// Reorder a standalone or split-group stage within the top tab strip.
    TopStageReorder { stage: StageId, index: usize },
    /// Merge the dragged panel with another top tab along `edge` into a split group.
    TopStageMerge { target: ResourceKey, edge: SplitEdge },
    /// Merge the dragged panel into another split group beside `target_leaf`.
    TopSplitMerge { target_leaf: LeafId, edge: SplitEdge },
    /// Swap two sibling leaves inside the same split group via the top strip.
    TopSplitSwap { stage: StageId, target_leaf: LeafId },
    /// Reorder one leaf before/after a sibling inside the same split group via the top strip.
    TopSplitReorder {
        stage: StageId,
        target_leaf: LeafId,
        after: bool,
    },
    /// Detach a leaf out of its split group into its own standalone stage.
    TopDetachToStage { index: Option<usize> },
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
    pub source_stage: StageId,
    pub source_leaf: LeafId,
    pub pointer: [f32; 2],
    pub target: Option<DragTarget>,
    pub preview: Option<DragPreview>,
    viewport: [f32; 4],
    base_tiling: TilingNode,
    base_rects: BTreeMap<LeafId, [f32; 4]>,
    top_strip: TopStripGeometry,
    single_tab_source: bool,
    single_pane_source_stage: bool,
}

/// The frame's drag coordinator.
#[derive(Default)]
pub struct DragCoordinator {
    active: Option<DragState>,
    top_strip: TopStripGeometry,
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
    pub fn set_top_strip_geometry(&mut self, top_strip: TopStripGeometry) {
        self.top_strip = top_strip;
    }

    pub fn top_strip_geometry(&self) -> &TopStripGeometry {
        &self.top_strip
    }

    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        &mut self,
        source: InstanceKey,
        source_stage: StageId,
        source_leaf: LeafId,
        viewport: [f32; 4],
        base_tiling: TilingNode,
        base_rects: BTreeMap<LeafId, [f32; 4]>,
        single_tab_source: bool,
        single_pane_source_stage: bool,
    ) {
        self.active = Some(DragState {
            source,
            source_stage,
            source_leaf,
            pointer: [0.0, 0.0],
            target: None,
            preview: None,
            viewport,
            base_tiling,
            base_rects,
            top_strip: self.top_strip.clone(),
            single_tab_source,
            single_pane_source_stage,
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
    /// Adaptive dodge policy (never stacks a dragged tab on top of an occupied pane):
    /// - Outer rims activate `DragTarget::GlobalSplit` (including orthogonal axis flip for 2 panes).
    /// - Cross-stage drops anywhere over an occupied leaf resolve to `DragTarget::Split` along the
    ///   nearest edge so existing content dodges aside.
    /// - Same-stage drops resolve to edge `DragTarget::Split` or center/header `DragTarget::Swap`.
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
                if state.source_stage != frame.active_stage() {
                    let target_res = frame
                        .pane(leaf)
                        .and_then(|p| p.selected.clone().or_else(|| p.items.first().cloned()))
                        .ok_or(FrameError::UnknownLeaf(leaf))?;
                    frame.combine_into_split(&state.source.resource, &target_res, edge)?;
                    Ok(true)
                } else {
                    let target = frame.split_leaf_edge(leaf, edge)?;
                    frame.move_panel(&state.source, target)?;
                    Ok(true)
                }
            }
            DragTarget::GlobalSplit { edge } => {
                let target = frame.split_root_edge(edge);
                frame.move_panel(&state.source, target)?;
                Ok(true)
            }
            DragTarget::TopStageReorder { stage, index } => {
                Ok(frame.reorder_stages(stage, index))
            }
            DragTarget::TopStageMerge { target, edge } => {
                frame.combine_into_split(&state.source.resource, &target, edge)?;
                Ok(true)
            }
            DragTarget::TopSplitMerge { target_leaf, edge } => {
                let target_res = frame
                    .pane(target_leaf)
                    .and_then(|p| p.selected.clone().or_else(|| p.items.first().cloned()))
                    .ok_or(FrameError::UnknownLeaf(target_leaf))?;
                frame.combine_into_split(&state.source.resource, &target_res, edge)?;
                Ok(true)
            }
            DragTarget::TopSplitSwap { stage, target_leaf } => {
                Ok(frame.swap_stage_leaves(stage, state.source_leaf, target_leaf))
            }
            DragTarget::TopSplitReorder {
                stage,
                target_leaf,
                after,
            } => Ok(frame.reorder_split_leaf(stage, state.source_leaf, target_leaf, after)),
            DragTarget::TopDetachToStage { index } => {
                let new_stage = frame.detach_leaf_to_stage(state.source_leaf)?;
                if let Some(index) = index {
                    frame.reorder_stages(new_stage, index);
                }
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

fn rect_contains([x, y, w, h]: [f32; 4], [px, py]: [f32; 2]) -> bool {
    w > 0.0 && h > 0.0 && px >= x && px <= x + w && py >= y && py <= y + h
}

fn resolve_top_strip_target(state: &DragState, pointer: [f32; 2]) -> Option<DragTarget> {
    let strip_rect = state.top_strip.strip_rect?;
    if !rect_contains(strip_rect, pointer) {
        return None;
    }
    for (stage_index, stage) in state.top_strip.stages.iter().enumerate() {
        if !rect_contains(stage.rect, pointer) {
            continue;
        }
        if stage.leaf_rects.len() > 1 {
            for (target_leaf, rect) in &stage.leaf_rects {
                if !rect_contains(*rect, pointer) {
                    continue;
                }
                let rel_x = ((pointer[0] - rect[0]) / rect[2].max(1.0)).clamp(0.0, 1.0);
                if stage.stage_id == state.source_stage {
                    if *target_leaf == state.source_leaf {
                        return None;
                    }
                    if (0.26..=0.74).contains(&rel_x) {
                        return Some(DragTarget::TopSplitSwap {
                            stage: stage.stage_id,
                            target_leaf: *target_leaf,
                        });
                    }
                    return Some(DragTarget::TopSplitReorder {
                        stage: stage.stage_id,
                        target_leaf: *target_leaf,
                        after: rel_x > 0.74,
                    });
                }
                let edge = if rel_x < 0.5 {
                    SplitEdge::Left
                } else {
                    SplitEdge::Right
                };
                return Some(DragTarget::TopSplitMerge {
                    target_leaf: *target_leaf,
                    edge,
                });
            }
            return None;
        }

        if let Some(target_res) = &stage.single_resource {
            let rel_x = ((pointer[0] - stage.rect[0]) / stage.rect[2].max(1.0)).clamp(0.0, 1.0);
            if stage.stage_id == state.source_stage && state.single_pane_source_stage {
                return None;
            }
            if (0.25..=0.75).contains(&rel_x) && *target_res != state.source.resource {
                let edge = if rel_x < 0.5 {
                    SplitEdge::Left
                } else {
                    SplitEdge::Right
                };
                return Some(DragTarget::TopStageMerge {
                    target: target_res.clone(),
                    edge,
                });
            }
            let target_idx = stage_index + usize::from(rel_x > 0.75);
            if !state.single_pane_source_stage {
                return Some(DragTarget::TopDetachToStage {
                    index: Some(target_idx),
                });
            }
            return Some(DragTarget::TopStageReorder {
                stage: state.source_stage,
                index: target_idx,
            });
        }
    }

    if !state.single_pane_source_stage {
        Some(DragTarget::TopDetachToStage { index: None })
    } else {
        Some(DragTarget::TopStageReorder {
            stage: state.source_stage,
            index: state.top_strip.stages.len(),
        })
    }
}

fn resolve_target(state: &DragState, pointer: [f32; 2], source_leaf: LeafId) -> Option<DragTarget> {
    if state
        .top_strip
        .strip_rect
        .is_some_and(|strip| rect_contains(strip, pointer))
    {
        return resolve_top_strip_target(state, pointer);
    }
    let in_active_stage = state.base_rects.contains_key(&source_leaf);
    let [vx, vy, vw, vh] = state.viewport;
    let in_stage = pointer[0] >= vx
        && pointer[0] <= vx + vw
        && pointer[1] >= vy
        && pointer[1] <= vy + vh;
    if in_stage && state.base_rects.len() >= 2 {
        let two_pane_ortho =
            in_active_stage && state.base_rects.len() == 2 && state.single_tab_source;
        if two_pane_ortho {
            let root_axis = match &state.base_tiling {
                TilingNode::Split { axis, .. } => Some(*axis),
                TilingNode::Leaf(_) => None,
            };
            let allows = |edge: SplitEdge| match root_axis {
                Some(SplitAxis::Horizontal) => matches!(edge, SplitEdge::Top | SplitEdge::Bottom),
                Some(SplitAxis::Vertical) => matches!(edge, SplitEdge::Left | SplitEdge::Right),
                None => false,
            };
            let rim_x = (vw * 0.18).clamp(44.0, 110.0);
            let rim_y = (vh * 0.18).clamp(44.0, 110.0);
            let top_rim = (vh * 0.14).min(10.0);
            let candidates = [
                ((pointer[0] - vx) / rim_x, pointer[0] - vx < rim_x, SplitEdge::Left),
                (
                    (vx + vw - pointer[0]) / rim_x,
                    vx + vw - pointer[0] < rim_x,
                    SplitEdge::Right,
                ),
                (
                    (pointer[1] - vy) / top_rim,
                    pointer[1] - vy <= top_rim,
                    SplitEdge::Top,
                ),
                (
                    (vy + vh - pointer[1]) / rim_y,
                    vy + vh - pointer[1] < rim_y,
                    SplitEdge::Bottom,
                ),
            ];
            if let Some((_, _, edge)) = candidates
                .into_iter()
                .filter(|(_, inside, edge)| *inside && allows(*edge))
                .min_by(|a, b| a.0.total_cmp(&b.0))
            {
                return Some(DragTarget::GlobalSplit { edge });
            }
        } else {
            let band = GLOBAL_EDGE_BAND.min(vw * 0.14).min(vh * 0.14);
            let candidates = [
                (pointer[0] - vx, SplitEdge::Left),
                (vx + vw - pointer[0], SplitEdge::Right),
                (pointer[1] - vy, SplitEdge::Top),
                (vy + vh - pointer[1], SplitEdge::Bottom),
            ];
            let exclude = (in_active_stage && state.single_tab_source).then_some(source_leaf);
            if let Some((_, edge)) = candidates
                .into_iter()
                .filter(|(d, edge)| {
                    let limit = if *edge == SplitEdge::Top {
                        band.min(14.0)
                    } else {
                        band
                    };
                    *d <= limit
                        && edge_touches_multiple_leaves(
                            &state.base_rects,
                            state.viewport,
                            *edge,
                            exclude,
                        )
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
            {
                return Some(DragTarget::GlobalSplit { edge });
            }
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
        if !in_active_stage || !state.single_tab_source {
            if in_active_stage && leaf == source_leaf {
                return None;
            }
            if width <= 0.0 || height <= 0.0 {
                return None;
            }
            let u = ((pointer[0] - x) / width).clamp(0.0, 1.0);
            let v = ((pointer[1] - y) / height).clamp(0.0, 1.0);
            let mut candidates = Vec::with_capacity(4);
            if width >= 240.0 {
                candidates.push((u, SplitEdge::Left));
                candidates.push((1.0 - u, SplitEdge::Right));
            }
            if height >= 160.0 {
                candidates.push((v, SplitEdge::Top));
                candidates.push((1.0 - v, SplitEdge::Bottom));
            }
            let edge = candidates
                .into_iter()
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, edge)| edge)
                .unwrap_or(if u < 0.5 {
                    SplitEdge::Left
                } else {
                    SplitEdge::Right
                });
            return Some(DragTarget::Split { leaf, edge });
        }

        if leaf == source_leaf {
            return None;
        }
        if pointer[1] < y + dimension::PANE_HEADER {
            return Some(DragTarget::Swap { leaf });
        }
        let content_y = y + dimension::PANE_HEADER;
        let content_h = (height - dimension::PANE_HEADER).max(0.0);
        if width <= 0.0 || content_h <= 0.0 {
            return Some(DragTarget::Swap { leaf });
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
        if distance <= 0.28 {
            Some(DragTarget::Split { leaf, edge })
        } else {
            Some(DragTarget::Swap { leaf })
        }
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
    match target {
        DragTarget::TopStageReorder { .. }
        | DragTarget::TopStageMerge { .. }
        | DragTarget::TopSplitMerge { .. }
        | DragTarget::TopSplitSwap { .. }
        | DragTarget::TopSplitReorder { .. }
        | DragTarget::TopDetachToStage { .. } => Some(DragPreview {
            leaf_rects: state.base_rects.clone(),
            drop_well: [0.0; 4],
            cut_seam: None,
            hide_source_leaf: false,
        }),
        &DragTarget::Tab { leaf } => {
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
        &DragTarget::Swap { leaf } => {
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
        &DragTarget::Split { leaf, edge } => {
            let collapsing_source = state.single_tab_source
                && state.base_rects.contains_key(&state.source_leaf)
                && leaf != state.source_leaf;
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
        &DragTarget::GlobalSplit { edge } => {
            let collapsing_source =
                state.single_tab_source && state.base_rects.contains_key(&state.source_leaf);
            let mut sim = if collapsing_source {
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
                hide_source_leaf: collapsing_source,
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
