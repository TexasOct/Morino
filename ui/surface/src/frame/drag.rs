//! Drag coordination: where a dragged instance would land, and applying it
//! without changing instance identity.

use std::collections::BTreeMap;

use octarium_ui_theme::design::dimension;

use crate::{
    frame::state::{DIVIDER_GAP, FrameError, FrameState, LeafId, SplitAxis},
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
    /// Split this leaf on the named edge.
    Split { leaf: LeafId, edge: SplitEdge },
}

/// One drag in flight.
#[derive(Clone, Debug, PartialEq)]
pub struct DragState {
    pub source: InstanceKey,
    pub source_leaf: LeafId,
    pub pointer: [f32; 2],
    pub target: Option<DragTarget>,
}

/// The frame's drag coordinator.
#[derive(Default)]
pub struct DragCoordinator {
    active: Option<DragState>,
}

impl DragCoordinator {
    pub fn begin(&mut self, source: InstanceKey, source_leaf: LeafId) {
        self.active = Some(DragState {
            source,
            source_leaf,
            pointer: [0.0, 0.0],
            target: None,
        });
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn state(&self) -> Option<&DragState> {
        self.active.as_ref()
    }

    pub fn cancel(&mut self) {
        self.active = None;
    }

    /// Resolve the pointer against the current leaf rectangles.
    ///
    /// Edges split (25% border band of the content region, subject to minimum
    /// split size); the center merges into another leaf as a tab; the header
    /// strip merges into another leaf as a tab.
    pub fn update(&mut self, rects: &BTreeMap<LeafId, [f32; 4]>, pointer: [f32; 2]) {
        let Some(state) = &mut self.active else {
            return;
        };
        state.pointer = pointer;
        let source_leaf = state.source_leaf;
        let hit = rects
            .iter()
            .find(|(_, rect)| {
                let [x, y, width, height] = **rect;
                pointer[0] >= x
                    && pointer[0] <= x + width
                    && pointer[1] >= y
                    && pointer[1] <= y + height
            })
            .map(|(leaf, rect)| (*leaf, *rect));
        state.target = hit.and_then(|(leaf, [x, y, width, height])| {
            if pointer[1] < y + dimension::PANE_HEADER {
                return (leaf != source_leaf).then_some(DragTarget::Tab { leaf });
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
        });
    }

    /// The rect a drop would affect, for the drag preview.
    pub fn preview(&self, frame: &FrameState) -> Option<[f32; 4]> {
        let target = self.active.as_ref()?.target.as_ref()?;
        match target {
            DragTarget::Tab { leaf } => {
                let [x, y, width, height] = frame.leaf_rect(*leaf)?;
                Some([
                    x,
                    y + dimension::PANE_HEADER,
                    width.max(0.0),
                    (height - dimension::PANE_HEADER).max(0.0),
                ])
            }
            DragTarget::Split { leaf, edge } => {
                let [x, y, width, height] = frame.leaf_rect(*leaf)?;
                let half_w = ((width - DIVIDER_GAP) * 0.5).max(0.0);
                let half_h = ((height - DIVIDER_GAP) * 0.5).max(0.0);
                Some(match edge {
                    SplitEdge::Left => [x, y, half_w, height],
                    SplitEdge::Right => [x + half_w + DIVIDER_GAP, y, half_w, height],
                    SplitEdge::Top => [x, y, width, half_h],
                    SplitEdge::Bottom => [x, y + half_h + DIVIDER_GAP, width, half_h],
                })
            }
        }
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
            DragTarget::Split { leaf, edge } => {
                let target = frame.split_leaf_edge(leaf, edge)?;
                frame.move_panel(&state.source, target)?;
                Ok(true)
            }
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
