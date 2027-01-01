//! Core frame data types: pane tabs, live instances, drawers, services, errors, and facts.

use std::{
    cell::RefCell,
    error::Error,
    fmt::{Display, Formatter},
    rc::Rc,
};

use super::tiling::LeafId;
use crate::{
    frame::stage::ResourceStagePlacement,
    plugin::{
        DaemonBridge, DemandLedger, DragPolicy, EventBus, GuardArbitrator, HostCommand,
        InstanceKey, NativeHost, PanelInstance, RequestBus, ResourceKey, ServiceContainer,
        SurfaceSlot, WorkerRegistry,
    },
};

/// One tiling leaf's tabs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaneState {
    pub items: Vec<ResourceKey>,
    pub selected: Option<ResourceKey>,
}

impl PaneState {
    pub fn select(&mut self, resource: &ResourceKey) -> bool {
        if self.items.contains(resource) {
            self.selected = Some(resource.clone());
            true
        } else {
            false
        }
    }

    pub fn remove(&mut self, resource: &ResourceKey) -> bool {
        let Some(index) = self.items.iter().position(|item| item == resource) else {
            return false;
        };
        self.items.remove(index);
        if self.selected.as_ref() == Some(resource) {
            self.selected = self.items.get(index).or_else(|| self.items.last()).cloned();
        }
        true
    }

    pub fn selected_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.items.iter().position(|item| item == selected)
    }
}

/// One live panel.
pub struct Instance {
    pub key: InstanceKey,
    pub leaf: LeafId,
    pub slot: SurfaceSlot,
    pub kind: &'static str,
    pub merge: Option<String>,
    pub drag_policy: DragPolicy,
    pub close_weight: i32,
    pub instance: Box<dyn PanelInstance>,
    /// Monotonic activation sequence for MRU focus fallback.
    pub last_active_seq: u64,
    /// Facts at the last lifecycle dispatch, to emit only transitions.
    pub last_facts: InstanceFacts,
}

/// The drawer's own state, independent of what draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawerState {
    pub active: Option<&'static str>,
    /// Last opened drawer id so toggling closed -> open returns to the same tab
    /// instead of always resetting to the first registered drawer.
    pub last_active: Option<&'static str>,
    pub docked_open: bool,
    pub overlay_open: bool,
    /// True while a slide-out close transition is playing before drawer
    /// instances are disposed.
    pub closing: bool,
    pub width: Option<f32>,
    /// Transition reveal, 0..=1.
    pub reveal: f32,
    /// Monotonic sequence incremented on every open/close transition to fence timers.
    pub close_seq: u64,
}

impl Default for DrawerState {
    fn default() -> Self {
        Self {
            active: None,
            last_active: None,
            docked_open: false,
            overlay_open: false,
            closing: false,
            width: None,
            reveal: 1.0,
            close_seq: 0,
        }
    }
}

impl DrawerState {
    pub fn is_visible(&self) -> bool {
        self.active.is_some() && !self.closing && (self.docked_open || self.overlay_open)
    }
}

/// Client-owned collaborators the frame shares with every instance.
#[derive(Clone, Default)]
pub struct FrameServices {
    pub daemon: DaemonBridge,
    pub native: NativeHost,
    pub workers: Rc<RefCell<WorkerRegistry>>,
    pub events: EventBus,
    pub requests: RequestBus,
    pub guards: GuardArbitrator,
    pub demands: DemandLedger,
    pub command_wake: Option<Rc<dyn Fn()>>,
    pub services: ServiceContainer,
}

/// Why a frame operation was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameError {
    UnknownKind(&'static str),
    UnknownDrawer(&'static str),
    UnknownLeaf(LeafId),
    UnknownPanel(ResourceKey),
    SlotMismatch {
        kind: &'static str,
        expected: SurfaceSlot,
        actual: SurfaceSlot,
    },
    DrawerMissing(&'static str),
    FixedPanel,
}

impl Display for FrameError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownKind(kind) => write!(formatter, "no provider for kind: {kind}"),
            Self::UnknownDrawer(drawer) => write!(formatter, "no drawer: {drawer}"),
            Self::UnknownLeaf(leaf) => write!(formatter, "no leaf: {leaf}"),
            Self::UnknownPanel(resource) => write!(formatter, "no instance: {resource}"),
            Self::SlotMismatch {
                kind,
                expected,
                actual,
            } => write!(formatter, "panel {kind} is in {actual:?}, not {expected:?}"),
            Self::DrawerMissing(kind) => write!(formatter, "drawer panel has no spec: {kind}"),
            Self::FixedPanel => write!(formatter, "panel is fixed in place"),
        }
    }
}

impl Error for FrameError {}

#[derive(Clone, Debug)]
pub(super) struct QueuedCommand {
    pub(super) source: Option<InstanceKey>,
    pub(super) command: HostCommand,
}

/// What one instance may observe about its own placement.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstanceFacts {
    pub visible: bool,
    pub focused: bool,
    pub bounds: Option<[f32; 4]>,
    pub maximized: bool,
    pub header_visible: bool,
    pub clip_scope: Option<[f32; 4]>,
    pub leaf: Option<LeafId>,
    /// The resource selected in the active leaf at this projection.
    pub active_resource: Option<ResourceKey>,
    /// Every tiled resource and its leaf.
    pub placements: Vec<(ResourceKey, LeafId)>,
    /// Every tiling leaf id.
    pub leaves: Vec<LeafId>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct FrameProjectionFacts {
    pub(super) active_resource: Option<ResourceKey>,
    pub(super) placements: Vec<(ResourceKey, LeafId)>,
    pub(super) leaves: Vec<LeafId>,
    pub(super) visible_resources: Vec<ResourceKey>,
    pub(super) tucked_resources: Vec<ResourceKey>,
    pub(super) stage_placements: Vec<ResourceStagePlacement>,
    pub(super) maximized: bool,
}
