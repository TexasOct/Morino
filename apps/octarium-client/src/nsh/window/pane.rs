//! Leaf selection, splits and retained resource placement.
use super::*;

pub(crate) use octarium_ui_window::{pane as item, placement};
pub(crate) mod projection;

impl octarium_ui_window::dock::projection::DockProjectionHost for ViewState {
    fn dock_navigation_blocked(&self) -> bool {
        self.navigation_blocked()
    }

    fn dock_topology(&self) -> Signal<Tiling> {
        self.topology
    }

    fn dock_maximized_leaf(&self) -> Signal<Option<LeafId>> {
        self.maximized_leaf
    }

    fn dock_retained_leaf_ids(&self) -> Vec<LeafId> {
        self.retained_leaf_ids()
    }

    fn dock_leaf(&self, id: LeafId) -> Self {
        self.for_leaf(id.0)
    }
}

impl ViewState {
    pub(super) fn leaf(&self) -> LeafState {
        LeafState {
            selected: self.selected,
            primary_surface: self.primary_surface,
            selection_revision: self.selection_revision,
            agent_selection: self.agent_selection,
            agent_awaiting: self.agent_awaiting,
            session_awaiting: self.session_awaiting,
        }
    }

    pub(crate) fn for_leaf(&self, index: usize) -> Self {
        let leaf = self.leaves.with_untracked(|leaves| leaves[index].clone());
        Self {
            selected: leaf.selected,
            primary_surface: leaf.primary_surface,
            selection_revision: leaf.selection_revision,
            agent_selection: leaf.agent_selection,
            agent_awaiting: leaf.agent_awaiting,
            session_awaiting: leaf.session_awaiting,
            leaf_index: index,
            routed: false,
            ..self.clone()
        }
    }

    pub(crate) fn leaf_id(&self) -> LeafId {
        LeafId(self.leaf_index)
    }

    pub(crate) fn leaf_close_locked(&self) -> bool {
        self.closes
            .with(|q| q.requests.iter().any(|r| r.capture.leaf == self.leaf_id()))
    }

    pub(crate) fn retained_leaf_ids(&self) -> Vec<LeafId> {
        self.leaves
            .with(|leaves| (0..leaves.len()).map(LeafId).collect())
    }

    pub(crate) fn switch_pane(&self) {
        if self.navigation_blocked() {
            return;
        }
        self.cancel_file_preparation();
        self.topology.update(|tree| {
            let leaves = tree.leaves();
            let index = leaves
                .iter()
                .position(|id| *id == tree.active())
                .unwrap_or(0);
            tree.focus(leaves[(index + 1) % leaves.len()]);
        });
    }

    pub(crate) fn active(&self) -> Self {
        self.for_leaf(self.topology.with(|tree| tree.active().0))
    }

    pub(crate) fn active_content(&self) -> Self {
        self.active()
    }

    pub(crate) fn active_session(&self) -> Memo<Option<SessionKey>> {
        let state = self.clone();
        computed(move || state.active().selected.get())
    }

    pub(crate) fn activate(&self) {
        if !self.navigation_blocked() {
            self.cancel_file_preparation();
            self.topology.update(|tree| tree.focus(self.leaf_id()));
        }
    }

    pub(crate) fn is_active(&self) -> Memo<bool> {
        let topology = self.topology;
        let id = self.leaf_id();
        computed(move || topology.with(|tree| tree.active() == id))
    }

    /// Additive real-resource placement admission for the next resource owner.
    /// Call only with an observed identity, not a label or active-workspace guess.
    pub(crate) fn place_resource(
        &self,
        resource: crate::nsh::window::pane::placement::ResourcePlacementId,
        leaf: LeafId,
    ) -> bool {
        if !self.resource_admitted(&resource, leaf) {
            return false;
        }
        self.placements.update(|p| p.place_resource(resource, leaf));
        true
    }

    pub(super) fn resource_admitted(
        &self,
        resource: &crate::nsh::window::pane::placement::ResourcePlacementId,
        leaf: LeafId,
    ) -> bool {
        !(self.navigation_blocked()
            || !self.topology.with_untracked(|t| t.contains(leaf))
            || self.for_leaf(leaf.0).leaf_close_locked()
            || self.placements.with_untracked(|p| {
                p.resources.iter().any(|(known, origin)| {
                    p.replaces(resource, known) && self.for_leaf(origin.0).leaf_close_locked()
                })
            })
            || self.closes.with_untracked(|q| {
                q.requests.iter().any(|r| {
                    r.capture.background.iter().any(|known| {
                        self.placements
                            .with_untracked(|p| p.replaces(resource, known))
                    }) || r.capture.workspace.as_ref() == Some(&resource.workspace)
                        && r.capture.resources.iter().any(|(_, identity)| {
                            let known = crate::nsh::window::pane::placement::ResourcePlacementId {
                                workspace: resource.workspace.clone(),
                                identity: identity.clone(),
                            };
                            self.placements
                                .with_untracked(|p| p.replaces(resource, &known))
                        })
                })
            }))
    }

    /// Window-owned reactive state, never owned by the menu/effect that split.
    pub(super) fn append_leaf(&self, id: LeafId) {
        assert_eq!(id.0, self.leaves.with_untracked(Vec::len));
        self.leaf_owner.run(|| self.make_leaf());
    }

    fn make_leaf(&self) {
        let selected = signal(None);
        let selection_revision = signal(0);
        let leaf = LeafState {
            selected,
            primary_surface: signal(true),
            selection_revision,
            agent_selection: signal(agent::Selection::default()),
            agent_awaiting: signal(None),
            session_awaiting: signal(None),
        };
        self.leaves.update(|leaves| leaves.push(leaf));
        let previous = signal(None);
        effect(move || {
            let next = selected.get();
            if previous.get_untracked() != next {
                previous.set(next);
                selection_revision.update(|revision| *revision += 1);
            }
        });
    }

    /// Generic tab open used by feature entry points. The feature owns scope
    /// admission; the window only places the tab.
    pub(crate) fn open_tab(&self, item: super::pane::item::PaneItem) -> bool {
        if self.navigation_blocked() || self.active().leaf_close_locked() {
            return false;
        }
        let Some(next) = self.plan_pane_navigation(item) else {
            return false;
        };
        self.publish_pane_navigation(next);
        true
    }

    #[cfg(test)]
    pub(crate) fn split_leaf(
        &self,
        axis: octarium_ui_window::dock::tiling::Axis,
    ) -> Option<LeafId> {
        if self.navigation_blocked() || self.leaf_close_locked() {
            return None;
        }
        let mut tree = self.topology.get_untracked();
        let id = tree.split(
            self.leaf_id(),
            axis,
            octarium_domain::workspace::MAX_LAYOUT_NODES,
        )?;
        self.append_leaf(id);
        self.topology.set(tree);
        Some(id)
    }

    // #[allow(dead_code)]
    // pub(crate) fn split_selected_tab(&self, axis: Axis) -> Option<LeafId> {
    //     let item = crate::nsh::window::pane::projection::Pane::new(self)
    //         .selected()
    //         .get_untracked()?;
    //     let capture = self.capture_tab_drag(item)?;
    //     self.drop_tab_at(
    //         &capture,
    //         self.leaf_id(),
    //         match axis {
    //             Axis::Horizontal => octarium_ui_window::dock::tiling::Edge::Right,
    //             Axis::Vertical => octarium_ui_window::dock::tiling::Edge::Bottom,
    //         },
    //     )
    // }

    /// Structural retirement is private to successful resource-close resolution.
    pub(crate) fn retire_closed_leaf(&self, id: LeafId) {
        if self.files_window().activating.get_untracked() {
            return;
        }
        let mut tree = self.topology.get_untracked();
        let Some(next) = tree.retire(id) else {
            return;
        };
        self.cancel_file_preparation();
        if next.0 == self.leaves.with_untracked(Vec::len) {
            self.append_leaf(next);
        }
        self.topology.set(tree);
        self.placements.update(|placements| {
            for leaf in placements.bodies.values_mut() {
                if *leaf == id {
                    *leaf = next;
                }
            }
            let workspace = self.model.with_untracked(|model| model.selected.clone());
            placements.resources.retain(|resource, leaf| {
                *leaf != id || Some(&resource.workspace) != workspace.as_ref()
            });
            let resources = &placements.resources;
            placements
                .canonical
                .retain(|_, resource| resources.contains_key(resource));
        });
    }
}
