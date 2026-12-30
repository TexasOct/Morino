//! Drawer visibility/transitions, close custody queues, panel retirement, and instance teardown.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::{
    FrameState,
    tiling::LeafId,
    types::{FrameError, Instance, InstanceFacts},
};
use crate::{
    frame::{
        close::{CloseDecision, CloseKind, ClosePrompt, ClosePromptItem},
        closing::CloseOutcome,
    },
    plugin::{InstanceKey, LifecycleEvent, PanelInstance, ResourceKey, SurfaceSlot},
};

impl FrameState {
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
}
