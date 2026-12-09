//! Drag geometry, capture, and activation contracts independent of feature authorities.

use std::{any::Any, sync::Arc};

use crate::{
    dock::tiling::{Edge, LeafId, Projection, Rect, Tiling},
    window::drag::propose_split_drop,
};
use octarium_api::{ServiceId, SessionKey, WorkspaceKey};
use octarium_ui_plugin_wire::KindId;
use octarium_ui_theme::style::dimension;

use crate::{
    closing::CloseQueue,
    pane::PaneItem,
    placement::{Placements, ResourcePlacementId},
};

#[derive(Clone, PartialEq)]
pub struct Geometry {
    pub projection: Projection,
    pub size: (f32, f32),
    pub gap: f32,
}

impl Geometry {
    pub fn new(projection: Projection, size: (f32, f32), gap: f32) -> Self {
        Self {
            projection,
            size,
            gap,
        }
    }

    pub fn admits(&self, before: &Tiling, candidate: &Tiling) -> bool {
        let (width, height) = self.size;
        let minimum = dimension::SPLIT_PANE_MIN;
        width.is_finite()
            && height.is_finite()
            && self.gap.is_finite()
            && width > 0.0
            && height > 0.0
            && self.gap >= 0.0
            && self.projection.leaves.len() == before.leaves().len()
            && before.display(width, height, self.gap, minimum) == self.projection
            && candidate
                .project(width, height, self.gap, minimum)
                .leaves
                .iter()
                .all(|(_, rect)| rect.width >= minimum && rect.height >= minimum)
    }

    pub fn preview(
        &self,
        capture: &DragCapture,
        target: LeafId,
        edge: Edge,
    ) -> Option<DragPreview> {
        let (candidate, moved) = capture.proposal(target, edge)?;
        let projection = candidate.project(
            self.size.0,
            self.size.1,
            self.gap,
            dimension::SPLIT_PANE_MIN,
        );
        let rect = projection
            .leaves
            .into_iter()
            .find(|(leaf, _)| *leaf == moved)?
            .1;
        Some(DragPreview {
            target,
            edge: Some(edge),
            index: None,
            rect,
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct DragPreview {
    pub target: LeafId,
    pub edge: Option<Edge>,
    pub index: Option<usize>,
    pub rect: Rect,
}

#[derive(Clone)]
pub struct DragCapture {
    pub source: LeafId,
    pub item: Option<PaneItem>,
    pub resource: Option<ResourcePlacementId>,
    pub workspace: WorkspaceKey,
    pub request: u64,
    pub service: Option<ServiceId>,
    pub topology: Tiling,
    pub placements: Placements,
    pub closes: CloseQueue,
    pub selections: Vec<(Option<SessionKey>, bool, u64)>,
    pub observed: Vec<(PaneItem, ResourcePlacementId)>,
    pub authority: Option<Arc<dyn Any>>,
    pub geometry: Option<Geometry>,
}

impl PartialEq for DragCapture {
    /// The authority is an opaque handle: equal only when it is the same one.
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
            && self.item == other.item
            && self.resource == other.resource
            && self.workspace == other.workspace
            && self.request == other.request
            && self.service == other.service
            && self.topology == other.topology
            && self.placements == other.placements
            && self.closes == other.closes
            && self.selections == other.selections
            && self.observed == other.observed
            && match (&self.authority, &other.authority) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            }
            && self.geometry == other.geometry
    }
}

impl DragCapture {
    /// The preview and commit use the same off-side topology proposal.
    pub fn proposal(&self, target: LeafId, edge: Edge) -> Option<(Tiling, LeafId)> {
        let source_tabs = self
            .placements
            .destinations
            .get(&(self.workspace.clone(), self.source))?;
        let (topology, leaf) = propose_split_drop(
            &self.topology,
            self.source,
            target,
            edge,
            self.item.as_ref().map(|_| source_tabs.items.len()),
        )?;
        if let Some(geometry) = &self.geometry
            && !geometry.admits(&self.topology, &topology)
        {
            return None;
        }
        Some((topology, leaf))
    }

    pub fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }

    /// The kind's own payload, downcast at the site that stored it.
    pub fn authority_as<T: 'static>(&self) -> Option<&T> {
        self.authority.as_deref()?.downcast_ref::<T>()
    }

    pub fn resource(&self) -> Option<&ResourcePlacementId> {
        self.resource.as_ref()
    }

    pub fn can_drop(&self, target: LeafId, edge: Edge) -> bool {
        self.geometry.is_some() && self.proposal(target, edge).is_some()
    }
}

/// A drop waiting for its kind's asynchronous preparation. The pending state
/// is opaque: only the registered kind knows what it is.
pub struct DragActivation {
    pub capture: DragCapture,
    pub target: LeafId,
    pub edge: Option<Edge>,
    pub index: Option<usize>,
    pub kind: KindId,
    pub pending: Box<dyn Any>,
}

#[cfg(test)]
mod tests {
    use octarium_api::{BackendId, SessionKey};
    use octarium_domain::{SessionId, workspace::WorkspaceId};

    use super::*;

    #[test]
    fn geometry_admits_valid_split_and_rejects_undersized_split() {
        let workspace = WorkspaceKey {
            backend: BackendId::parse("drag").unwrap(),
            workspace: WorkspaceId::parse("one").unwrap(),
        };
        let mut placements = Placements::default();
        let tab_a = PaneItem::session(SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new("a"),
        });
        let tab_b = PaneItem::session(SessionKey {
            workspace: workspace.clone(),
            session: SessionId::new("b"),
        });
        placements.destinations.insert(
            (workspace.clone(), LeafId(0)),
            crate::placement::Destinations {
                items: vec![tab_a.clone(), tab_b],
                selected: Some(tab_a.clone()),
            },
        );
        let topology = Tiling::default();
        let wide = Geometry::new(
            topology.display(1200.0, 800.0, 8.0, dimension::SPLIT_PANE_MIN),
            (1200.0, 800.0),
            8.0,
        );
        let narrow = Geometry::new(
            topology.display(300.0, 800.0, 8.0, dimension::SPLIT_PANE_MIN),
            (300.0, 800.0),
            8.0,
        );
        let mut capture = DragCapture {
            source: LeafId(0),
            item: Some(tab_a),
            resource: None,
            workspace,
            request: 1,
            service: None,
            topology,
            placements,
            closes: CloseQueue::default(),
            selections: Vec::new(),
            observed: Vec::new(),
            authority: None,
            geometry: Some(wide),
        };
        assert!(capture.can_drop(LeafId(0), Edge::Right));
        capture.geometry = Some(narrow);
        assert!(!capture.can_drop(LeafId(0), Edge::Right));
    }
}
