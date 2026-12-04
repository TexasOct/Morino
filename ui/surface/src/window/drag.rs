//! Topology and tab order for a captured Dock drag.
use octarium_domain::workspace::MAX_LAYOUT_NODES;

use crate::dock::tiling::{Edge, LeafId, Tiling};

/// A whole pane and a singleton tab keep their original leaf. A tab in a
/// multi-tab pane gets a new leaf at the requested edge.
pub fn propose_split_drop(
    captured: &Tiling,
    source: LeafId,
    target: LeafId,
    edge: Edge,
    source_tab_count: Option<usize>,
) -> Option<(Tiling, LeafId)> {
    let mut topology = captured.clone();
    let destination = if source_tab_count.is_some_and(|count| count != 1) {
        topology.split_at(target, edge, MAX_LAYOUT_NODES)?
    } else {
        topology.relocate(source, target, edge).then_some(source)?
    };
    Some((topology, destination))
}

#[derive(Clone, PartialEq)]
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
    /// Use the host's current selection to pick the fallback. `selected` can
    /// still contain the captured selection from before the host switched tabs.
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
