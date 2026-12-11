//! A drag moves placements, never native hosts or backend resources.
mod gesture;
pub(crate) use gesture::{Coordinator, overlay, tab};
use nsh_core::prelude::*;
use octarium_ui_window::{
    dock::tiling::{Edge, LeafId},
    window::tab::{PollResult, Preparation},
};

use super::{
    ViewState, kinds,
    pane::{placement::ResourcePlacementId, projection::Pane},
};
use octarium_ui_window::plugin::TabItem;

pub(crate) type Capture = octarium_ui_window::drag::DragCapture;
pub(crate) type Activation = octarium_ui_window::drag::DragActivation;

impl ViewState {
    pub(crate) fn capture_tab_drag(&self, item: TabItem) -> Option<Capture> {
        let resource = self.observed_drag_resource(&item)?;
        self.capture_drag(Some(item), Some(resource))
    }

    pub(crate) fn capture_pane_drag(&self) -> Option<Capture> {
        self.capture_drag(None, None)
    }

    fn capture_drag(
        &self,
        item: Option<TabItem>,
        resource: Option<ResourcePlacementId>,
    ) -> Option<Capture> {
        let navigation_free =
            !self.navigation_blocked() && self.closes.with_untracked(|q| q.requests.is_empty());
        let topology = self.topology.get_untracked();
        let topology_has_leaf = topology.contains(self.leaf_id());
        let selected = self.model.with_untracked(|m| {
            m.selected
                .clone()
                .map(|ws| (ws, m.request, m.service.clone()))
        });
        let placements = self.placements.get_untracked();
        let destination_ready = selected.as_ref().is_some_and(|(workspace, _, _)| {
            placements
                .destinations
                .get(&(workspace.clone(), self.leaf_id()))
                .is_some_and(|tabs| !tabs.items.is_empty())
        });
        let item_ready = match (&item, &resource) {
            (Some(item), Some(resource)) => {
                Pane::new(self).items().get_untracked().contains(item)
                    && placements.resources.get(resource) == Some(&self.leaf_id())
            }
            (Some(_), None) => false,
            _ => true,
        };
        if !(navigation_free && topology_has_leaf && destination_ready && item_ready) {
            return None;
        }
        let (workspace, request, service) = selected?;
        let observed = Pane::new(self)
            .items()
            .get_untracked()
            .into_iter()
            .filter_map(|item| {
                // Background restored tabs are logical only. Their order is
                // already fenced by the complete placements snapshot; they do
                // not need a native receipt to move an observed sibling.
                let resource = self.observed_drag_resource(&item)?;
                (placements.resources.get(&resource) == Some(&self.leaf_id()))
                    .then_some((item, resource))
            })
            .collect::<Vec<_>>();
        let authority = item.as_ref().and_then(|item| {
            let item = super::kinds::pane_item(item)?;
            super::kinds::drag_authority(self, &item, &workspace)
        });
        Some(Capture {
            source: self.leaf_id(),
            item,
            resource,
            workspace,
            request,
            service,
            topology,
            placements,
            closes: self.closes.get_untracked(),
            selections: self.drag_selections(),
            observed,
            authority,
            geometry: self.dock_drag.geometry(),
        })
    }

    fn drag_selections(&self) -> Vec<(Option<octarium_api::SessionKey>, bool, u64)> {
        self.leaves.with(|leaves| {
            leaves
                .iter()
                .map(|leaf| {
                    (
                        leaf.selected.get(),
                        leaf.primary_surface.get(),
                        leaf.selection_revision.get(),
                    )
                })
                .collect()
        })
    }

    /// Also reactive: menu availability must reflect this same captured
    /// transaction, never silently recapture after a selection or layout change.
    pub(crate) fn drag_fresh(&self, capture: &Capture) -> bool {
        !self.navigation_blocked()
            && self.model.with(|m| {
                m.selected.as_ref() == Some(&capture.workspace)
                    && m.request == capture.request
                    && m.service == capture.service
            })
            && super::kinds::drag_authority_is_current(self, capture)
            && self.topology.get() == capture.topology
            && self.placements.get() == capture.placements
            && self.closes.get() == capture.closes
            && self.drag_selections() == capture.selections
            && capture
                .geometry
                .as_ref()
                .is_none_or(|geometry| self.dock_drag.geometry().as_ref() == Some(geometry))
            && capture.observed.iter().all(|(item, resource)| {
                self.for_leaf(capture.source.0)
                    .observed_drag_resource(item)
                    .as_ref()
                    == Some(resource)
            })
            && capture.item.as_ref().is_none_or(|item| {
                self.for_leaf(capture.source.0)
                    .observed_drag_resource(item)
                    .as_ref()
                    == capture.resource.as_ref()
            })
    }

    pub(crate) fn observed_drag_resource(&self, item: &TabItem) -> Option<ResourcePlacementId> {
        kinds::drag_capture(self, item)
    }

    /// Called by pointer and keyboard paths. No split is published before all
    /// fallible admission (including actor activation) has completed.
    pub(crate) fn drop_tab_at(
        &self,
        capture: &Capture,
        target: LeafId,
        edge: Edge,
    ) -> Option<LeafId> {
        self.drop_tab_to(capture, target, Some(edge), None)
    }

    pub(crate) fn drop_tab_to(
        &self,
        capture: &Capture,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
    ) -> Option<LeafId> {
        if !self.drag_fresh(capture) || !capture.topology.contains(target) {
            return None;
        }
        if let Some(edge) = edge {
            capture.proposal(target, edge)?;
        } else if capture.item.is_none() {
            return None;
        }

        match kinds::prepare(self, capture, target, edge, index) {
            Preparation::Ready => {}
            Preparation::Waiting(pending) => {
                let kind = capture.item.as_ref()?.kind();
                *self.drag_activation.borrow_mut() = Some(Activation {
                    capture: capture.clone(),
                    target,
                    edge,
                    index,
                    kind,
                    pending,
                });
                return None;
            }
            Preparation::Refused => return None,
        }
        self.commit_drag(capture, target, edge, index)
    }

    pub(super) fn poll_drag_activation(&self) {
        let Some(activation) = self.drag_activation.borrow_mut().take() else {
            return;
        };
        match kinds::poll(self, &activation) {
            PollResult::Waiting => {
                *self.drag_activation.borrow_mut() = Some(activation);
            }
            PollResult::Ready => {
                self.files_activating.set(false);
                self.commit_drag(
                    &activation.capture,
                    activation.target,
                    activation.edge,
                    activation.index,
                );
            }
            PollResult::Cancelled => self.files_activating.set(false),
            PollResult::Failed(error) => {
                self.files_activating.set(false);
                self.model.update(|m| m.error = Some(error));
            }
        }
    }

    fn commit_drag(
        &self,
        capture: &Capture,
        target: LeafId,
        edge: Option<Edge>,
        index: Option<usize>,
    ) -> Option<LeafId> {
        if !self.drag_fresh(capture) {
            return None;
        }
        let (mut topology, next) = if let Some(edge) = edge {
            capture.proposal(target, edge)?
        } else {
            (capture.topology.clone(), target)
        };
        let Some(item) = capture.item.as_ref() else {
            self.cancel_file_preparation();
            self.topology.set(topology);
            return Some(capture.source);
        };
        // Allocation must agree with the permanently retained, monotonic registry.
        let allocated = !capture.topology.contains(next);
        if allocated && next.0 != self.leaves.with_untracked(Vec::len) {
            return None;
        }
        if edge.is_some() && next == capture.source {
            self.cancel_file_preparation();
            self.topology.set(topology);
            return Some(next);
        }
        let mut placements = capture.placements.clone();
        let source_selected = Pane::new(&self.for_leaf(capture.source.0))
            .selected()
            .get_untracked();
        let source = placements
            .destinations
            .get_mut(&(capture.workspace.clone(), capture.source))?;
        let old_index = source.remove_dragged(item, source_selected.as_ref())?;
        let moved_selection = source_selected.as_ref() == Some(item);
        let source_items = source.items.clone();
        let source_fallback = source.selected.clone();
        let destination = placements
            .destinations
            .entry((capture.workspace.clone(), next))
            .or_default();
        destination.insert_dragged(
            item.clone(),
            index,
            (next == capture.source).then_some(old_index),
        );
        let resource = capture.resource.clone()?;
        // One logical owner per resource: moving it replaces the old slot
        // instead of leaving a stale sibling behind.
        placements.place_resource(resource.clone(), next);
        if let Some(body) = kinds::native_body(self, &item.kind()) {
            placements.bodies.insert(body, next);
            placements.canonical.insert(body, resource);
        }
        if next != capture.source && source_items.is_empty() {
            topology.retire(capture.source)?;
            placements
                .destinations
                .remove(&(capture.workspace.clone(), capture.source));
        }
        topology.focus(next);
        self.cancel_file_preparation();
        if allocated {
            self.append_leaf(next);
        }
        let origin = self.for_leaf(capture.source.0);
        let destination = self.for_leaf(next.0);
        batch(|| {
            publish_selection(
                &origin,
                &destination,
                item,
                moved_selection,
                source_fallback.as_ref(),
                &source_items,
            );
            self.placements.set(placements);
            self.topology.set(topology);
            kinds::after_drop(&destination, item);
        });
        // A settled placement can be checkpointed now; previews and refused editor moves never
        // reach here.
        self.checkpoint_layout();
        Some(next)
    }
}

#[cfg(test)]
pub(in crate::nsh) mod tests;

pub(crate) fn publish_selection(
    origin: &ViewState,
    destination: &ViewState,
    item: &TabItem,
    moved_selection: bool,
    source_fallback: Option<&TabItem>,
    source_items: &[TabItem],
) {
    let moved_session = octarium_ui_sessions::window::identity::key(item);
    let fallback = source_fallback.and_then(octarium_ui_sessions::window::identity::key);
    if let Some(selection) = octarium_ui_sessions::window::tab::source_selection_after_drag(
        origin.selected.get_untracked().as_ref(),
        moved_session,
        moved_selection,
        fallback,
        source_items
            .iter()
            .filter_map(octarium_ui_sessions::window::identity::key),
    ) {
        origin.selected.set(selection);
    }
    if moved_selection {
        origin.primary_surface.set(fallback.is_some());
    }
    origin.selection_revision.update(|revision| *revision += 1);
    if let Some(key) = moved_session {
        destination.selected.set(Some(key.clone()));
    }
    destination.primary_surface.set(moved_session.is_some());
    destination
        .selection_revision
        .update(|revision| *revision += 1);
}
