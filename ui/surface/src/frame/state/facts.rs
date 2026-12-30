//! Instance fact projection, memoized snapshots, host bridges, and plugin launch queries.

use std::{
    collections::{BTreeMap, HashSet},
    rc::Rc,
};

use nsh_core::prelude::{Memo, computed};

use super::{
    FrameState,
    tiling::{LeafId, SinglePaneReason},
    types::{FrameProjectionFacts, InstanceFacts, QueuedCommand},
};
use crate::{
    frame::stage::ResourceStagePlacement,
    plugin::{
        HostBridge, HostCommand, HostDependencies, HostSnapshot, InstanceKey, LifecycleEvent,
        OpenPanelSummary, ResourceKey, SearchEntry, SurfaceSlot,
    },
};

impl FrameState {
    /// Recompute per-instance visibility, focus and bounds. The snapshot
    /// memos read this map through a version signal, so plugins see their own
    /// placement without touching frame state.
    pub fn sync_facts(&mut self) {
        let stage = self.stage_geometry();
        let rects = self
            .drag
            .live_preview()
            .map(|preview| preview.leaf_rects.clone())
            .unwrap_or_else(|| stage.leaf_rects.clone());
        let hidden_leaf = self.drag_hidden_leaf();
        let active_stage_id = self.active_stage;
        let active = self.current_stage().active_leaf;
        let maximized = matches!(stage.single_pane, SinglePaneReason::Maximized(_));
        let compact = self.snapshot.compact.get();
        let visible_leaf = stage.single_pane.leaf();
        let active_resource = self
            .current_stage()
            .panes
            .get(&active)
            .and_then(|pane| pane.selected.clone());
        let previous_active = self.frame_facts.borrow().active_resource.clone();
        if let Some(res) = &active_resource
            && let Some(key) = self
                .instance_for_resource(res)
                .map(|instance| instance.key.clone())
            && let Some(instance) = self.instances.get_mut(&key)
            && (previous_active.as_ref() != Some(res) || instance.last_active_seq == 0)
        {
            self.activation_seq = self.activation_seq.saturating_add(1);
            instance.last_active_seq = self.activation_seq;
        }
        let current = self.current_stage();
        let mut placements: Vec<(ResourceKey, LeafId)> = Vec::new();
        let mut stage_placements: Vec<ResourceStagePlacement> = Vec::new();
        for (stage_index, stage_entry) in self.stages.iter().enumerate() {
            let is_active_stage = stage_entry.id == active_stage_id;
            let in_split_group = stage_entry.is_split();
            let tucked_survivor = is_active_stage
                .then_some(stage.single_pane.leaf())
                .flatten();
            for leaf in stage_entry.leaf_order() {
                let Some(pane) = stage_entry.panes.get(&leaf) else {
                    continue;
                };
                let tucked = tucked_survivor.is_some_and(|survivor| survivor != leaf);
                let slot = stage_entry.spatial_slot(leaf);
                for item in &pane.items {
                    let listed_in_sidebar = self
                        .registry
                        .descriptor(item.kind)
                        .is_some_and(|descriptor| descriptor.listed_in_sidebar);
                    placements.push((item.clone(), leaf));
                    stage_placements.push(ResourceStagePlacement {
                        resource: item.clone(),
                        stage_id: stage_entry.id,
                        stage_index,
                        leaf,
                        active_stage: is_active_stage,
                        in_split_group,
                        tucked,
                        listed_in_sidebar,
                        slot,
                    });
                }
            }
        }
        let leaves: Vec<LeafId> = current.panes.keys().copied().collect();
        let mut facts = BTreeMap::new();
        for instance in self.instances.values() {
            let in_active_stage = self.stage_for_leaf(instance.leaf) == Some(active_stage_id);
            let selected = self
                .pane(instance.leaf)
                .and_then(|pane| pane.selected.as_ref())
                == Some(&instance.key.resource);
            let visible = match instance.slot {
                SurfaceSlot::Tiling => {
                    in_active_stage
                        && self.main_page.is_none()
                        && selected
                        && visible_leaf.is_none_or(|only| only == instance.leaf)
                        && hidden_leaf != Some(instance.leaf)
                }
                SurfaceSlot::MainPage => self.main_page.as_ref() == Some(&instance.key),
                SurfaceSlot::RightDrawer => {
                    self.main_page.is_none()
                        && self.drawer.active == Some(instance.kind)
                        && stage.drawer.is_mounted()
                }
            };
            let bounds = visible
                .then(|| rects.get(&instance.leaf).copied())
                .flatten();
            let focused = match instance.slot {
                SurfaceSlot::MainPage => visible,
                SurfaceSlot::RightDrawer => {
                    visible && !self.drawer.closing && instance.leaf == active
                }
                _ => visible && instance.leaf == active,
            };
            facts.insert(
                instance.key.clone(),
                InstanceFacts {
                    visible,
                    focused,
                    bounds,
                    maximized,
                    header_visible: !(compact
                        && instance
                            .instance
                            .hides_compact_header()
                            .is_some_and(|hidden| hidden.get())),
                    clip_scope: bounds,
                    leaf: Some(instance.leaf),
                    active_resource: active_resource.clone(),
                    placements: placements.clone(),
                    leaves: leaves.clone(),
                },
            );
        }
        let visible_resources: Vec<ResourceKey> = current
            .panes
            .iter()
            .filter(|(leaf, _)| {
                self.main_page.is_none()
                    && visible_leaf.is_none_or(|only| only == **leaf)
                    && hidden_leaf != Some(**leaf)
            })
            .filter_map(|(_, pane)| pane.selected.clone())
            .collect();
        let tucked_resources: Vec<ResourceKey> = self
            .tucked_tabs()
            .into_iter()
            .map(|tab| tab.resource)
            .collect();
        *self.frame_facts.borrow_mut() = FrameProjectionFacts {
            active_resource: active_resource.clone(),
            placements: placements.clone(),
            leaves: leaves.clone(),
            visible_resources,
            tucked_resources,
            stage_placements,
            maximized,
        };
        let mut live_resources = HashSet::new();
        for instance in self.instances.values() {
            if instance.slot != SurfaceSlot::Tiling {
                continue;
            }
            if self
                .registry
                .descriptor(instance.kind)
                .is_some_and(|descriptor| descriptor.listed_in_sidebar)
            {
                live_resources.insert(instance.key.resource.clone());
            }
        }
        {
            let mut open_panels = self.open_panels.borrow_mut();
            open_panels.retain(|resource, _| live_resources.contains(resource));
            for instance in self.instances.values() {
                if instance.slot != SurfaceSlot::Tiling
                    || !live_resources.contains(&instance.key.resource)
                    || open_panels.contains_key(&instance.key.resource)
                {
                    continue;
                }
                if let Some(tab) = instance.instance.tab_presentation() {
                    let sidebar_decoration = instance
                        .instance
                        .tab_sidebar_decoration()
                        .unwrap_or_else(|| tab.decoration.clone());
                    let sidebar_status = instance.instance.tab_sidebar_status();
                    open_panels.insert(
                        instance.key.resource.clone(),
                        OpenPanelSummary {
                            resource: instance.key.resource.clone(),
                            title: tab.title,
                            accessibility: tab.accessibility,
                            status: instance.instance.tab_status(),
                            renders_status: instance.instance.tab_renders_status(),
                            decoration: tab.decoration,
                            sidebar_decoration,
                            sidebar_status,
                        },
                    );
                }
            }
        }
        *self.facts.borrow_mut() = facts.clone();
        self.facts_counter = self.facts_counter.wrapping_add(1);
        let version = self.facts_counter;
        // Release the `Stored` borrow before notifying: observers read it.
        if let Some(signal) = self.facts_version.try_with(|signal| *signal) {
            signal.set(version);
        }

        // Lifecycle is a transition, never a repeated fact.
        for instance in self.instances.values_mut() {
            let current = facts.get(&instance.key).cloned().unwrap_or_default();
            let previous = instance.last_facts.clone();
            let mut events = Vec::new();
            if current.visible != previous.visible {
                events.push(if current.visible {
                    LifecycleEvent::Shown
                } else {
                    LifecycleEvent::Hidden
                });
            }
            if current.focused != previous.focused {
                events.push(if current.focused {
                    LifecycleEvent::Focused
                } else {
                    LifecycleEvent::Blurred
                });
            }
            instance.last_facts = current;
            for event in events {
                instance.instance.on_lifecycle(event);
            }
        }
    }

    fn facts_memo<T: PartialEq + 'static>(
        &self,
        key: &InstanceKey,
        read: impl Fn(&InstanceFacts) -> T + 'static,
    ) -> Memo<T> {
        let facts = self.facts.clone();
        let version = self.facts_version;
        let key = key.clone();
        computed(move || {
            version.try_with(|signal| {
                let _version = signal.get();
            });
            facts
                .borrow()
                .get(&key)
                .map(&read)
                .unwrap_or_else(|| read(&InstanceFacts::default()))
        })
    }

    fn frame_facts_memo<T: PartialEq + 'static>(
        &self,
        read: impl Fn(&FrameProjectionFacts) -> T + 'static,
    ) -> Memo<T> {
        let frame_facts = self.frame_facts.clone();
        let version = self.facts_version;
        computed(move || {
            version.try_with(|signal| {
                let _version = signal.get();
            });
            read(&frame_facts.borrow())
        })
    }

    fn frame_snapshot(&self) -> HostSnapshot {
        let mut snapshot = self.snapshot.clone();
        snapshot.maximized = self.frame_facts_memo(|facts| facts.maximized);
        snapshot.active_resource = self.frame_facts_memo(|facts| facts.active_resource.clone());
        snapshot.placements = self.frame_facts_memo(|facts| facts.placements.clone());
        snapshot.leaves = self.frame_facts_memo(|facts| facts.leaves.clone());
        snapshot.visible_resources = self.frame_facts_memo(|facts| facts.visible_resources.clone());
        snapshot.tucked_resources = self.frame_facts_memo(|facts| facts.tucked_resources.clone());
        snapshot.stage_placements = self.frame_facts_memo(|facts| facts.stage_placements.clone());
        snapshot
    }

    /// The host snapshot one instance sees: global facts plus its own
    /// visibility, focus, bounds and maximized state.
    pub fn snapshot_for(&self, key: &InstanceKey) -> HostSnapshot {
        let mut snapshot = self.frame_snapshot();
        snapshot.visible = self.facts_memo(key, |facts| facts.visible);
        snapshot.focused = self.facts_memo(key, |facts| facts.focused);
        snapshot.bounds = self.facts_memo(key, |facts| facts.bounds);
        snapshot.maximized = self.facts_memo(key, |facts| facts.maximized);
        snapshot.header_visible = self.facts_memo(key, |facts| facts.header_visible);
        snapshot.clip_scope = self.facts_memo(key, |facts| facts.clip_scope);
        snapshot.leaf_id = self.facts_memo(key, |facts| facts.leaf);
        snapshot.active_resource = self.facts_memo(key, |facts| facts.active_resource.clone());
        snapshot.placements = self.facts_memo(key, |facts| facts.placements.clone());
        snapshot.leaves = self.facts_memo(key, |facts| facts.leaves.clone());
        snapshot
    }

    /// The facts last projected for one instance.
    pub fn instance_facts(&self, key: &InstanceKey) -> InstanceFacts {
        self.facts.borrow().get(key).cloned().unwrap_or_default()
    }

    /// The bridge one instance talks through. Commands are queued with their
    /// source so `CloseSelf` and `ToggleMaximizeSelf` know who asked.
    pub(super) fn bridge_for(&self, source: InstanceKey) -> HostBridge {
        let snapshot = self.snapshot_for(&source);
        let saved_label = self.persisted_labels.get(&source.resource).cloned();
        let commands = self.commands.clone();
        let wake = self.services.command_wake.clone();
        let sink = Rc::new(move |command: HostCommand| {
            commands.borrow_mut().push(QueuedCommand {
                source: Some(source.clone()),
                command,
            });
            if let Some(wake) = &wake {
                wake();
            }
        });
        self.bridge(snapshot, sink).with_saved_label(saved_label)
    }

    pub fn primary_launcher(&self) -> Option<nsh_core::prelude::AnyElement> {
        self.registry
            .providers()
            .find(|p| p.descriptor().primary_candidate)?
            .mount_launcher(self.bridge(self.frame_snapshot(), self.command_sink()))
    }

    pub fn primary_empty(&self) -> Option<nsh_core::prelude::AnyElement> {
        self.registry
            .providers()
            .find(|p| p.descriptor().primary_candidate)?
            .mount_empty(
                self.bridge(self.frame_snapshot(), self.command_sink()),
                self.active_leaf(),
            )
    }

    pub fn sidebar_sections(&self) -> Vec<nsh_core::prelude::AnyElement> {
        let snapshot = self.frame_snapshot();
        let sink = self.command_sink();
        self.registry
            .providers()
            .filter_map(|provider| {
                provider.mount_sidebar_section(self.bridge(snapshot.clone(), sink.clone()))
            })
            .collect()
    }

    pub fn search_entries(&self, query: &str) -> Vec<SearchEntry> {
        self.registry
            .providers()
            .flat_map(|provider| provider.search_entries(query))
            .collect()
    }

    pub fn persisted_resource_title(
        &self,
        resource: &ResourceKey,
        label: Option<&str>,
    ) -> Option<String> {
        self.registry
            .provider(resource.kind)
            .and_then(|provider| provider.persisted_title(resource, label))
    }

    pub fn host_bridge(&self) -> HostBridge {
        self.bridge(self.frame_snapshot(), self.command_sink())
    }

    fn bridge(&self, snapshot: HostSnapshot, sink: Rc<dyn Fn(HostCommand)>) -> HostBridge {
        HostBridge::new(
            snapshot,
            HostDependencies {
                commands: sink,
                daemon: self.services.daemon.clone(),
                native: self.services.native.clone(),
                workers: self.services.workers.clone(),
                events: self.services.events.clone(),
                requests: self.services.requests.clone(),
                guards: self.services.guards.clone(),
                demands: self.services.demands.clone(),
                services: self.services.services.clone(),
                open_panels: self.open_panels.clone(),
            },
        )
    }

    pub fn queued_commands(&self) -> usize {
        self.commands.borrow().len()
    }

}
