//! The frame state machine: tiling tree, panes, instances, drawer, close
//! custody, guards and drag. It names no feature.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    rc::Rc,
};

use morino_api::WorkspaceKey;
use morino_i18n::message::UiText;
use morino_ui_kit::{design::FeedbackLevel, style::StatusLight};
use nsh_core::prelude::{Memo, Signal, Stored, signal, stored};

use crate::{
    frame::{
        activity::{WorkspaceStatusRollup, combine_status},
        arbitration::{EscapeAction, EscapeSignals, escape, navigation_blocked},
        closing::CloseQueue,
        drag::DragCoordinator,
        drawer::DrawerStage,
        stage::{StageId, StageState},
    },
    plugin::{
        AddMenuEntry, DemandLedger, DragPolicy, EventBus, GuardArbitrator, HostSnapshot,
        InstanceKey, ModalRequest, MorinoPlugin, OpenPanelSummary, PaneSizeConstraints,
        PanelDescriptor, PanelProvider, PluginRegistry, RegistryError, RequestBus, ResourceKey,
        SurfaceSlot, WindowFocusHook,
    },
};

mod closing;
mod commands;
mod facts;
mod layout;
mod tiling;
mod types;

pub use self::tiling::{
    DEFAULT_COMPANION_SPLIT_RATIO, DIVIDER_GAP, LeafId, SinglePaneReason, SplitAxis, SplitHandle,
    StageGeometry, TilingNode, TuckedTab,
};
pub use self::types::{DrawerState, FrameError, FrameServices, Instance, InstanceFacts, PaneState};

use self::tiling::sanitize_rect;
use self::types::{FrameProjectionFacts, QueuedCommand};

/// The Workspace Frame state.
pub struct FrameState {
    registry: PluginRegistry,
    snapshot: HostSnapshot,
    persisted_labels: BTreeMap<ResourceKey, String>,
    services: FrameServices,
    viewport: [f32; 4],
    commands: Rc<RefCell<Vec<QueuedCommand>>>,
    facts: Rc<RefCell<BTreeMap<InstanceKey, InstanceFacts>>>,
    frame_facts: Rc<RefCell<FrameProjectionFacts>>,
    open_panels: Rc<RefCell<HashMap<ResourceKey, OpenPanelSummary>>>,
    facts_counter: u64,
    activation_seq: u64,
    facts_version: Stored<Signal<u64>>,
    stages: Vec<StageState>,
    active_stage: StageId,
    next_stage: StageId,
    next_leaf: LeafId,
    instances: BTreeMap<InstanceKey, Instance>,
    main_page: Option<InstanceKey>,
    drawer: DrawerState,
    /// While mobile, retain only the desktop preference for the current workspace.
    pub(crate) desktop_drawer_visible: Option<bool>,
    layout_generation: u64,
    close_queue: CloseQueue,
    close_errors: Vec<(InstanceKey, String)>,
    toasts: Vec<(UiText, FeedbackLevel)>,
    modals: Vec<ModalRequest>,
    reconnect_requested: bool,
    pending_workspace: Option<String>,
    drag: DragCoordinator,
    focus_hook: Option<Rc<dyn WindowFocusHook>>,
}

impl FrameState {
    pub fn new(
        registry: PluginRegistry,
        snapshot: HostSnapshot,
        services: FrameServices,
        viewport: [f32; 4],
    ) -> Self {
        let mut frame = Self {
            registry,
            snapshot,
            persisted_labels: BTreeMap::new(),
            services,
            viewport,
            commands: Rc::new(RefCell::new(Vec::new())),
            facts: Rc::new(RefCell::new(BTreeMap::new())),
            frame_facts: Rc::new(RefCell::new(FrameProjectionFacts::default())),
            open_panels: Rc::new(RefCell::new(HashMap::new())),
            facts_counter: 0,
            activation_seq: 0,
            facts_version: stored(signal(0)),
            stages: vec![StageState::single(0, 0)],
            active_stage: 0,
            next_stage: 1,
            next_leaf: 1,
            instances: BTreeMap::new(),
            main_page: None,
            drawer: DrawerState::default(),
            desktop_drawer_visible: None,
            layout_generation: 0,
            close_queue: CloseQueue::new(),
            close_errors: Vec::new(),
            toasts: Vec::new(),
            modals: Vec::new(),
            reconnect_requested: false,
            pending_workspace: None,
            drag: DragCoordinator::default(),
            focus_hook: None,
        };
        let host = frame.host_bridge();
        frame.registry.notify_frame_ready(host);
        frame
    }

    pub fn registry(&self) -> &PluginRegistry {
        &self.registry
    }

    /// Install one plugin after the frame exists; later opens see it.
    pub fn install(&mut self, plugin: &dyn MorinoPlugin) -> Result<(), RegistryError> {
        self.registry.install(plugin)
    }

    /// Register one provider directly, for a composition root that owns the
    /// provider but not a plugin wrapper.
    pub fn register_provider(
        &mut self,
        provider: Rc<dyn PanelProvider>,
    ) -> Result<(), RegistryError> {
        self.registry.register_provider(provider)
    }

    pub fn snapshot(&self) -> &HostSnapshot {
        &self.snapshot
    }

    pub fn services(&self) -> &FrameServices {
        &self.services
    }

    pub fn guards(&self) -> &GuardArbitrator {
        &self.services.guards
    }

    pub fn events(&self) -> &EventBus {
        &self.services.events
    }

    pub fn requests(&self) -> &RequestBus {
        &self.services.requests
    }

    pub fn demands(&self) -> &DemandLedger {
        &self.services.demands
    }

    pub fn viewport(&self) -> [f32; 4] {
        self.viewport
    }

    pub fn set_viewport(&mut self, viewport: [f32; 4]) {
        self.viewport = viewport;
        self.sync_facts();
    }

    fn stage_index(&self, id: StageId) -> Option<usize> {
        self.stages.iter().position(|s| s.id == id)
    }

    fn stage_index_for_leaf(&self, leaf: LeafId) -> Option<usize> {
        self.stages.iter().position(|s| s.contains_leaf(leaf))
    }

    fn current_stage(&self) -> &StageState {
        let idx = self.stage_index(self.active_stage).unwrap_or(0);
        &self.stages[idx]
    }

    fn current_stage_mut(&mut self) -> &mut StageState {
        let idx = self.stage_index(self.active_stage).unwrap_or(0);
        &mut self.stages[idx]
    }

    pub fn stages(&self) -> &[StageState] {
        &self.stages
    }

    pub fn active_stage(&self) -> StageId {
        self.active_stage
    }

    pub fn stage(&self, id: StageId) -> Option<&StageState> {
        self.stages.iter().find(|s| s.id == id)
    }

    pub fn stage_for_leaf(&self, leaf: LeafId) -> Option<StageId> {
        self.stages
            .iter()
            .find(|s| s.contains_leaf(leaf))
            .map(|s| s.id)
    }

    pub fn tiling(&self) -> &TilingNode {
        &self.current_stage().tiling
    }

    pub fn panes(&self) -> &BTreeMap<LeafId, PaneState> {
        &self.current_stage().panes
    }

    pub fn pane(&self, leaf: LeafId) -> Option<&PaneState> {
        self.stages.iter().find_map(|s| s.panes.get(&leaf))
    }

    fn pane_mut(&mut self, leaf: LeafId) -> Option<&mut PaneState> {
        self.stages.iter_mut().find_map(|s| s.panes.get_mut(&leaf))
    }

    pub fn active_leaf(&self) -> LeafId {
        self.current_stage().active_leaf
    }

    /// Return the reactive tab title (and initial fallback string) for the
    /// active open tab, or the first open tab in stage order when the active
    /// leaf is empty.
    pub fn active_tab_title_memo(&self) -> Option<(Option<Memo<String>>, String)> {
        let stage = self.current_stage();
        let resource = stage
            .panes
            .get(&stage.active_leaf)
            .and_then(|pane| pane.selected.as_ref().or_else(|| pane.items.first()))
            .or_else(|| {
                self.stages.iter().find_map(|s| {
                    s.leaf_order().into_iter().find_map(|leaf| {
                        let pane = s.panes.get(&leaf)?;
                        pane.selected.as_ref().or_else(|| pane.items.first())
                    })
                })
            })?;
        let pres = self
            .instance_for_resource(resource)
            .and_then(|inst| inst.instance.tab_presentation());
        let fallback = pres
            .as_ref()
            .map(|p| p.title.get_untracked())
            .unwrap_or_else(|| resource.key.clone());
        Some((pres.map(|p| p.title), fallback))
    }

    pub fn maximized_leaf(&self) -> Option<LeafId> {
        self.current_stage().maximized_leaf
    }

    pub fn layout_generation(&self) -> u64 {
        self.layout_generation
    }

    /// Mobile drawers are transient. Returning to desktop restores its saved visibility.
    pub fn set_mobile_drawer_layout(&mut self, mobile: bool) {
        if self.desktop_drawer_visible.is_some() == mobile {
            return;
        }
        let reopen = if mobile {
            self.desktop_drawer_visible = Some(self.drawer.is_visible());
            false
        } else {
            self.desktop_drawer_visible.take().unwrap_or(false)
        };
        if self.drawer.is_visible() || self.drawer.closing {
            self.close_drawer();
        }
        if reopen && let Some(id) = self.drawer.last_active {
            let _ = self.show_drawer(id);
        }
    }

    pub fn drawer(&self) -> &DrawerState {
        &self.drawer
    }

    pub fn drawer_close_seq(&self) -> u64 {
        self.drawer.close_seq
    }

    pub fn drawer_mut(&mut self) -> &mut DrawerState {
        &mut self.drawer
    }

    pub fn main_page(&self) -> Option<&InstanceKey> {
        self.main_page.as_ref()
    }

    /// Whether the active main page declares that it occludes native panels.
    pub fn main_page_occludes_native(&self) -> bool {
        self.main_page
            .as_ref()
            .and_then(|key| self.registry.descriptor(key.resource.kind))
            .is_some_and(|descriptor| descriptor.occludes_native)
    }

    /// Collect shell-level overlays declared by installed panel providers.
    pub fn mount_shell_overlays(&self) -> Vec<nsh_core::prelude::AnyElement> {
        let host = self.host_bridge();
        self.registry
            .providers()
            .filter_map(|provider| provider.mount_shell_overlay(host.clone()))
            .collect()
    }

    pub fn close_queue(&self) -> &CloseQueue {
        &self.close_queue
    }

    pub fn take_close_errors(&mut self) -> Vec<(InstanceKey, String)> {
        std::mem::take(&mut self.close_errors)
    }

    pub fn close_errors(&self) -> &[(InstanceKey, String)] {
        &self.close_errors
    }

    pub fn drag(&self) -> &DragCoordinator {
        &self.drag
    }

    pub fn drag_mut(&mut self) -> &mut DragCoordinator {
        &mut self.drag
    }

    /// Begin dragging one instance; its identity is the drag's identity.
    pub fn begin_drag(&mut self, key: &InstanceKey) -> Result<(), FrameError> {
        let (leaf, policy) = self
            .instances
            .get(key)
            .map(|instance| (instance.leaf, instance.drag_policy))
            .ok_or_else(|| FrameError::UnknownPanel(key.resource.clone()))?;
        if policy == DragPolicy::Fixed {
            return Err(FrameError::FixedPanel);
        }
        let stage_id = self
            .stage_for_leaf(leaf)
            .ok_or(FrameError::UnknownLeaf(leaf))?;
        let single_pane_source_stage = self.stage(stage_id).is_some_and(|stage| !stage.is_split());
        let stage = self.stage_geometry();
        let viewport = stage.tiling_viewport;
        let base_tiling = match stage.single_pane.leaf() {
            Some(only) => TilingNode::Leaf(only),
            None => self.tiling().clone(),
        };
        let base_rects = stage.leaf_rects;
        let single_tab_source = self.pane(leaf).is_some_and(|pane| pane.items.len() <= 1);
        self.drag.begin(
            key.clone(),
            stage_id,
            leaf,
            viewport,
            base_tiling,
            base_rects,
            single_tab_source,
            single_pane_source_stage,
        );
        self.sync_facts();
        Ok(())
    }

    pub fn cancel_drag(&mut self) {
        self.drag.cancel();
        self.sync_facts();
    }

    /// Resolve the pointer against the frozen drag tiling.
    pub fn update_drag(&mut self, pointer: [f32; 2]) {
        if self.drag.update(pointer) {
            self.sync_facts();
        }
    }

    /// Apply the drop; the instance key is unchanged.
    pub fn finish_drag(&mut self) -> Result<bool, FrameError> {
        let mut drag = std::mem::take(&mut self.drag);
        let result = drag.finish(self);
        self.drag = drag;
        self.sync_facts();
        result
    }

    pub fn instances(&self) -> impl Iterator<Item = &Instance> {
        self.instances.values()
    }

    pub fn instance(&self, key: &InstanceKey) -> Option<&Instance> {
        self.instances.get(key)
    }

    pub fn instance_count(&self) -> usize {
        self.instances.len()
    }

    /// Aggregates `tab_status` across mounted tiling instances in the active workspace.
    /// Returns `None` when no mounted tiling tab reports a status.
    pub fn active_workspace_tab_status(&self) -> Option<(WorkspaceKey, StatusLight)> {
        let raw = self.snapshot.workspace_id.get()?;
        let workspace: WorkspaceKey = serde_json::from_str(&raw).ok()?;
        let mut found = false;
        let mut strongest = StatusLight::Normal;
        for instance in self.instances.values() {
            if instance.slot != SurfaceSlot::Tiling
                || instance.key.workspace_scope.as_deref() != Some(raw.as_str())
            {
                continue;
            }
            if let Some(memo) = instance.instance.tab_status() {
                found = true;
                strongest = combine_status(strongest, memo.get());
            }
        }
        found.then_some((workspace, strongest))
    }

    /// Combines the active frame's tab rollup with background provider statuses.
    pub fn workspace_statuses(&self) -> WorkspaceStatusRollup {
        let active = self.active_workspace_tab_status();
        let mut background = HashMap::new();
        for provider in self.registry.providers() {
            for (workspace, status) in provider.workspace_statuses() {
                if status == StatusLight::Normal {
                    continue;
                }
                background
                    .entry(workspace)
                    .and_modify(|existing| *existing = combine_status(*existing, status))
                    .or_insert(status);
            }
        }
        WorkspaceStatusRollup { active, background }
    }

    /// Mounts the live provider view for an already open resource instance.
    pub fn mount_resource(&self, resource: &ResourceKey) -> Option<nsh_core::prelude::AnyElement> {
        let key = self.instance_for_resource(resource)?.key.clone();
        let instance = self.instance(&key)?;
        Some(instance.instance.mount())
    }

    /// Mounts an open resource instance, wrapping tiling panels in the shared
    /// focus boundary so `PanelFocus` and native focus listeners match
    /// `WorkspaceFrame`.
    pub fn mount_resource_in_boundary(
        frame: &std::rc::Rc<std::cell::RefCell<super::WorkspaceFrame>>,
        resource: &ResourceKey,
    ) -> Option<nsh_core::prelude::AnyElement> {
        let (slot, sink, guards, snapshot) = {
            let borrowed = frame.borrow();
            let state = borrowed.state();
            let instance = state.instance_for_resource(resource)?;
            (
                instance.slot,
                state.command_sink(),
                state.guards().clone(),
                state.snapshot_for(&instance.key),
            )
        };
        if slot != crate::plugin::SurfaceSlot::Tiling {
            let borrowed = frame.borrow();
            return borrowed.state().mount_resource(resource);
        }
        let mount_frame = std::rc::Rc::clone(frame);
        let mount_resource = resource.clone();
        Some(super::focus::boundary(
            resource.clone(),
            sink,
            guards,
            snapshot,
            || true,
            move || {
                let borrowed = mount_frame.borrow();
                borrowed
                    .state()
                    .mount_resource(&mount_resource)
                    .unwrap_or_else(|| {
                        nsh_core::prelude::IntoElement::into_element(nsh_core::prelude::view())
                    })
            },
        ))
    }

    pub fn mount_navigation_for(
        &self,
        resource: &ResourceKey,
        on_select: std::rc::Rc<dyn Fn()>,
    ) -> Option<nsh_core::prelude::AnyElement> {
        let key = self.instance_for_resource(resource)?.key.clone();
        let instance = self.instance(&key)?;
        instance.instance.mount_navigation(on_select)
    }

    pub fn instance_for_resource(&self, resource: &ResourceKey) -> Option<&Instance> {
        self.instances
            .values()
            .find(|instance| &instance.key.resource == resource)
    }

    pub fn instance_key(&self, resource: &ResourceKey) -> InstanceKey {
        InstanceKey::new(self.snapshot.workspace_id.get(), resource.clone())
    }

    /// Minimum `(width, height)` requested by the visible content in `leaf`.
    pub fn leaf_min_size(&self, leaf: LeafId) -> (f32, f32) {
        let fallback = PaneSizeConstraints::default();
        let resource = self
            .pane(leaf)
            .and_then(|pane| pane.selected.as_ref().or_else(|| pane.items.first()));
        let Some(resource) = resource else {
            return (fallback.min_width, fallback.min_height);
        };
        self.registry.descriptor(resource.kind).map_or(
            (fallback.min_width, fallback.min_height),
            |descriptor| {
                (
                    descriptor.min_size.min_width,
                    descriptor.min_size.min_height,
                )
            },
        )
    }

    /// Compute the full stage layout projection (drawer mode/width, folded
    /// single-pane decision, clamped leaf rects, and dividers) from one pass.
    pub fn stage_geometry(&self) -> StageGeometry {
        let viewport = sanitize_rect(self.viewport);
        let compact = self.snapshot.compact.get();
        let window_single_pane = self.snapshot.single_pane.get();
        let current = self.current_stage();
        let active_leaf = current.active_leaf;
        let full_min = current
            .tiling
            .min_size(DIVIDER_GAP, &|leaf| self.leaf_min_size(leaf));
        let maximized_leaf = current
            .maximized_leaf
            .filter(|leaf| current.tiling.contains(*leaf));
        let visible_tree_min = if let Some(leaf) = maximized_leaf {
            self.leaf_min_size(leaf)
        } else if window_single_pane {
            self.leaf_min_size(active_leaf)
        } else {
            full_min
        };
        let drawer = DrawerStage::build_with_tree_min(
            &self.registry,
            &self.drawer,
            viewport[2],
            visible_tree_min.0,
            compact,
            maximized_leaf.is_some(),
        );
        let tiling_viewport = [
            viewport[0],
            viewport[1],
            (viewport[2] - drawer.occupied_width()).max(0.0),
            viewport[3],
        ];
        let single_pane = if let Some(leaf) = maximized_leaf {
            SinglePaneReason::Maximized(leaf)
        } else if current.panes.len() > 1
            && (window_single_pane
                || (tiling_viewport[2] > 0.0
                    && tiling_viewport[3] > 0.0
                    && (tiling_viewport[2] + 0.01 < full_min.0
                        || tiling_viewport[3] + 0.01 < full_min.1)))
        {
            SinglePaneReason::NarrowViewport(active_leaf)
        } else {
            SinglePaneReason::None
        };
        let (leaf_rects, split_handles, boundaries) = match single_pane.leaf() {
            Some(only) => (
                BTreeMap::from([(only, tiling_viewport)]),
                Vec::new(),
                Vec::new(),
            ),
            None => current
                .tiling
                .project_clamped(tiling_viewport, DIVIDER_GAP, &|leaf| {
                    self.leaf_min_size(leaf)
                }),
        };
        StageGeometry {
            viewport,
            tiling_viewport,
            tree_min_size: full_min,
            drawer,
            single_pane,
            leaf_rects,
            split_handles,
            boundaries,
        }
    }

    pub fn single_pane_reason(&self) -> SinglePaneReason {
        self.stage_geometry().single_pane
    }

    pub fn leaf_rects(&self) -> BTreeMap<LeafId, [f32; 4]> {
        self.stage_geometry().leaf_rects
    }

    pub fn leaf_rect(&self, leaf: LeafId) -> Option<[f32; 4]> {
        self.leaf_rects().get(&leaf).copied()
    }

    /// Leaf rects including any active non-destructive live drag-parting preview.
    pub fn projected_leaf_rects(&self) -> BTreeMap<LeafId, [f32; 4]> {
        self.drag
            .live_preview()
            .map(|preview| preview.leaf_rects.clone())
            .unwrap_or_else(|| self.leaf_rects())
    }

    /// Source leaf currently hidden under an active floating drag preview.
    pub fn drag_hidden_leaf(&self) -> Option<LeafId> {
        self.drag
            .state()
            .filter(|state| state.preview.as_ref().is_some_and(|p| p.hide_source_leaf))
            .map(|state| state.source_leaf)
    }

    pub fn is_leaf_visible(&self, leaf: LeafId) -> bool {
        self.single_pane_reason()
            .leaf()
            .is_none_or(|only| only == leaf)
    }

    /// Divider hit rects for the current tiling; none when folded to a single pane.
    pub fn dividers(&self) -> Vec<[f32; 4]> {
        self.split_handles()
            .into_iter()
            .map(|handle| handle.rect)
            .collect()
    }

    /// Interactive split handles for the current tiling; none when folded to a single pane.
    pub fn split_handles(&self) -> Vec<SplitHandle> {
        self.stage_geometry().split_handles
    }

    /// Launchable primary resources supplied by registered tiling providers.
    pub fn tiling_launch_items(&self) -> Vec<(PanelDescriptor, ResourceKey)> {
        self.registry
            .providers()
            .filter_map(|provider| {
                let descriptor = provider.descriptor();
                (descriptor.slot == SurfaceSlot::Tiling)
                    .then(|| provider.primary_resource().map(|res| (descriptor, res)))
                    .flatten()
            })
            .collect()
    }

    /// Extensible `+` menu entries contributed by all registered providers,
    /// grouped by section and sorted by `(section, order)`.
    pub fn add_menu_entries(&self) -> Vec<(&'static str, AddMenuEntry)> {
        let host = self.host_bridge();
        let mut entries: Vec<(&'static str, AddMenuEntry)> = self
            .registry
            .providers()
            .flat_map(|provider| {
                let kind = provider.descriptor().kind;
                provider
                    .add_menu_entries(&host)
                    .into_iter()
                    .map(move |entry| (kind, entry))
            })
            .collect();
        entries.sort_by_key(|(_, entry)| (entry.section, entry.order));
        entries
    }

    /// Resize one split; returns false for an unknown index.
    pub fn set_split_ratio(&mut self, index: usize, ratio: f32) -> bool {
        if self.current_stage_mut().tiling.set_ratio(index, ratio) {
            self.sync_facts();
            true
        } else {
            false
        }
    }

    /// Flip `Horizontal <-> Vertical` on one split; returns false for an unknown index.
    pub fn flip_split_axis(&mut self, index: usize) -> bool {
        if self.current_stage_mut().tiling.flip_split(index) {
            self.sync_facts();
            true
        } else {
            false
        }
    }

    /// Swap the two children of one split; returns false for an unknown index.
    pub fn swap_split_children(&mut self, index: usize) -> bool {
        if self.current_stage_mut().tiling.swap_split_children(index) {
            self.sync_facts();
            true
        } else {
            false
        }
    }

    /// Reset all split ratios to 50/50.
    pub fn equalize_splits(&mut self) {
        self.current_stage_mut().tiling.equalize_all();
        self.sync_facts();
    }

    pub fn drawer_stage(&self) -> DrawerStage {
        self.stage_geometry().drawer
    }

    pub fn escape(&self, signals: EscapeSignals) -> EscapeAction {
        escape(&self.services.guards, signals)
    }

    pub fn navigation_blocked(&self) -> bool {
        navigation_blocked(&self.services.guards)
    }
}
