//! Multi-stage workspace model: each stage holds either one standalone panel or
//! a tiled group of panels projected as a single top-bar entry.

use std::collections::BTreeMap;

use crate::{
    frame::state::{LeafId, PaneState, TilingNode},
    plugin::ResourceKey,
};

/// Stable in-memory identifier for one stage (a standalone tab or a split group
/// in the top tab strip).
pub type StageId = u64;

/// Coarse normalized spatial role of a pane inside a stage, exposed to sidebars
/// for status/location annotations without exposing tree geometry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SpatialSlot {
    Single,
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    TopSpan,
    BottomSpan,
}

/// Summary of where one open tiling resource sits across all workspace stages.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResourceStagePlacement {
    pub resource: ResourceKey,
    pub stage_id: StageId,
    pub stage_index: usize,
    pub leaf: LeafId,
    pub active_stage: bool,
    pub in_split_group: bool,
    pub tucked: bool,
    pub listed_in_sidebar: bool,
    pub slot: SpatialSlot,
}

/// One top-level stage: either a standalone panel or a split tiling group.
#[derive(Clone, Debug, PartialEq)]
pub struct StageState {
    pub id: StageId,
    pub tiling: TilingNode,
    pub panes: BTreeMap<LeafId, PaneState>,
    pub active_leaf: LeafId,
    pub maximized_leaf: Option<LeafId>,
}

impl StageState {
    pub fn single(id: StageId, leaf: LeafId) -> Self {
        Self {
            id,
            tiling: TilingNode::leaf(leaf),
            panes: BTreeMap::from([(leaf, PaneState::default())]),
            active_leaf: leaf,
            maximized_leaf: None,
        }
    }

    pub fn is_split(&self) -> bool {
        self.panes.len() > 1
    }

    pub fn leaf_order(&self) -> Vec<LeafId> {
        self.tiling.leaves()
    }

    pub fn contains_leaf(&self, leaf: LeafId) -> bool {
        self.panes.contains_key(&leaf)
    }

    /// Coarse spatial role of `leaf` inside this stage.
    pub fn spatial_slot(&self, leaf: LeafId) -> SpatialSlot {
        if self.panes.len() <= 1 || !self.contains_leaf(leaf) {
            return SpatialSlot::Single;
        }
        let rects = self.tiling.rects([0.0, 0.0, 1.0, 1.0], 0.0);
        let Some([x, y, w, h]) = rects.get(&leaf).copied() else {
            return SpatialSlot::Single;
        };
        let full_w = w >= 0.95;
        let full_h = h >= 0.95;
        if full_w && full_h {
            return SpatialSlot::Single;
        }
        let top = y <= 0.05;
        let bottom = y + h >= 0.95;
        let left = x <= 0.05;
        let right = x + w >= 0.95;
        if full_w {
            return if self.panes.len() >= 3 {
                if top && !bottom {
                    SpatialSlot::TopSpan
                } else {
                    SpatialSlot::BottomSpan
                }
            } else if top && !bottom {
                SpatialSlot::Top
            } else {
                SpatialSlot::Bottom
            };
        }
        if full_h {
            return if left && !right {
                SpatialSlot::Left
            } else {
                SpatialSlot::Right
            };
        }
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        if cy < 0.5 {
            if cx < 0.5 {
                SpatialSlot::TopLeft
            } else {
                SpatialSlot::TopRight
            }
        } else if cx < 0.5 {
            SpatialSlot::BottomLeft
        } else {
            SpatialSlot::BottomRight
        }
    }
}
