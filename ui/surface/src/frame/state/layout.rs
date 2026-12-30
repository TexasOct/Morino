//! Panel placement, tiling splits, focus, tab selection, stages, and maximize/tucking.

use std::{
    collections::{BTreeMap, HashSet},
    rc::Rc,
};

use super::{
    FrameState,
    tiling::{
        DEFAULT_COMPANION_SPLIT_RATIO, DIVIDER_GAP, LeafId, SinglePaneReason, SplitAxis,
        TilingNode, TuckedTab,
    },
    types::{DrawerState, FrameError, Instance, InstanceFacts, PaneState},
};
use crate::{
    frame::{
        closing::CloseQueue,
        drag::SplitEdge,
        persistence::MAX_PERSISTED_LABEL_BYTES,
        stage::{StageId, StageState},
    },
    plugin::{
        ContentFocus, DragPolicy, InstanceKey, LifecycleEvent, PlacementHint, ResourceKey,
        SurfaceSlot, WindowFocusHook,
    },
};

impl FrameState {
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

    pub(super) fn ensure_primary_except(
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

    pub(super) fn ensure_primary_except_set(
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
        let (src_key, policy) = self
            .instance_for_resource(source)
            .map(|i| (i.key.clone(), i.drag_policy))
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
        // Splitting the anchor leaf first also handles moving one tab out of
        // the anchor leaf: the source leaves the original pane and the fresh
        // leaf keeps the anchor's tabs.
        let fresh = self.split_leaf_inner(target_leaf, edge, 0.5)?;
        self.move_panel(&src_key, fresh)?;
        if let Some(stage_idx) = self.stage_index_for_leaf(fresh) {
            self.stages[stage_idx].tiling.rebalance_ratios();
            self.sync_facts();
        }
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
}
