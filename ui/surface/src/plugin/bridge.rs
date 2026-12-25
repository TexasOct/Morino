//! The bidirectional gateway between one plugin instance and its client.
//!
//! Inbound is a read-only [snapshot](HostSnapshot): reactive signals the
//! plugin may read, never the client's global model. Outbound is the
//! [command](HostCommand) and [event](DomainEvent) vocabulary, plus guards,
//! demand declarations and narrow services.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use morino_i18n::I18n;
use morino_ui_kit::{
    design::{TypeRole, typography},
    style::StatusLight,
};
use nsh_core::prelude::{AnyElement, Memo, ReadSignal};
use serde_json::Value;

use crate::{
    frame::ResourceStagePlacement,
    plugin::{
        ResourceKey,
        command::HostCommand,
        daemon::DaemonBridge,
        demand::{DemandHandle, DemandKey, DemandLedger},
        descriptor::{DrawerWidthContext, DrawerWidthRange, WidthPolicy},
        event::{DomainEvent, EventBus, EventSubscription},
        guard::{GuardArbitrator, GuardKind, GuardLease},
        native::NativeHost,
        request::RequestBus,
        request_policy::LinkPhase,
        service::ServiceContainer,
        worker::WorkerRegistry,
    },
};

/// The stable identity of one mounted instance.
///
/// It never changes while the instance lives, so a retained native view can
/// be keyed by it and moved between leaves without remounting.
#[derive(Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct InstanceKey {
    pub workspace_scope: Option<String>,
    pub resource: ResourceKey,
}

impl InstanceKey {
    pub fn new(workspace_scope: Option<String>, resource: ResourceKey) -> Self {
        Self {
            workspace_scope,
            resource,
        }
    }
}

/// Font metrics the host resolves once, so a plugin never reaches the theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontTokens {
    pub body: TypeRole,
    pub caption: TypeRole,
    pub mono: TypeRole,
}

impl Default for FontTokens {
    fn default() -> Self {
        Self {
            body: typography::BODY,
            caption: typography::SECONDARY,
            mono: typography::CODE,
        }
    }
}

/// The client facts a plugin may observe.
#[derive(Clone)]
pub struct HostSnapshot {
    pub compact: Memo<bool>,
    pub single_pane: Memo<bool>,
    pub keyboard_visible: Memo<bool>,
    pub connected: Memo<bool>,
    pub link_phase: Memo<LinkPhase>,
    pub visible: Memo<bool>,
    pub focused: Memo<bool>,
    pub window_foreground: Memo<bool>,
    pub maximized: Memo<bool>,
    pub bounds: Memo<Option<[f32; 4]>>,
    /// Whether the pane header may show for this instance.
    pub header_visible: Memo<bool>,
    /// The native clip rect, equal to the visible bounds.
    pub clip_scope: Memo<Option<[f32; 4]>>,
    /// The tiling leaf this instance is placed in, if any.
    pub leaf_id: Memo<Option<u64>>,
    /// The connection epoch; it changes when the link reconnects.
    pub connection_epoch: Memo<u64>,
    /// The resource selected in the frame's active leaf.
    pub active_resource: Memo<Option<ResourceKey>>,
    /// Every tiled resource and the leaf it sits in.
    pub placements: Memo<Vec<(ResourceKey, u64)>>,
    /// Every tiling leaf id.
    pub leaves: Memo<Vec<u64>>,
    /// Resources currently visible in tiling panes.
    pub visible_resources: Memo<Vec<ResourceKey>>,
    /// Resources currently tucked while another leaf is maximized.
    pub tucked_resources: Memo<Vec<ResourceKey>>,
    /// Stage & spatial slot placement across every open tiling resource.
    pub stage_placements: Memo<Vec<ResourceStagePlacement>>,
    pub workspace_id: Memo<Option<String>>,
    pub locale: ReadSignal<Rc<RefCell<I18n>>>,
    pub font_tokens: Memo<FontTokens>,
}

/// Neutral cached tab summary for an open sidebar-listed panel instance.
#[derive(Clone)]
pub struct OpenPanelSummary {
    pub resource: ResourceKey,
    pub title: Memo<String>,
    pub accessibility: Memo<String>,
    pub status: Option<Memo<StatusLight>>,
    pub renders_status: bool,
    pub decoration: Rc<dyn Fn() -> AnyElement>,
    /// Sidebar-only leading artwork; defaults to `decoration`.
    pub sidebar_decoration: Rc<dyn Fn() -> AnyElement>,
    /// Sidebar-only always-resident trailing status indicator, when the panel
    /// owns a custom status glyph.
    pub sidebar_status: Option<Rc<dyn Fn() -> AnyElement>>,
}

/// Shared `+` menu builder exposed to sidebar sections so their `+` trigger
/// matches the top tab-strip `+` menu.
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub struct AddMenuService {
    pub has_entries: Rc<dyn Fn() -> bool>,
    pub build_rows: Rc<dyn Fn(ReadSignal<Rc<RefCell<I18n>>>, Memo<bool>) -> Vec<AnyElement>>,
}

/// Shared tab context-menu wrapper exposed to sidebar sections so right-clicking
/// any open session or panel row matches the tab strip and pane header actions.
#[derive(Clone)]
#[allow(clippy::type_complexity)]
pub struct TabMenuService {
    pub wrap_row: Rc<
        dyn Fn(
            ResourceKey,
            ReadSignal<Rc<RefCell<I18n>>>,
            Memo<bool>,
            nsh_core::prelude::ElementRef,
            AnyElement,
        ) -> AnyElement,
    >,
}

impl HostSnapshot {
    /// A neutral snapshot with only the locale set; the host fills the rest.
    pub fn new(locale: ReadSignal<Rc<RefCell<I18n>>>) -> Self {
        Self {
            compact: nsh_core::prelude::computed(|| false),
            single_pane: nsh_core::prelude::computed(|| false),
            keyboard_visible: nsh_core::prelude::computed(|| false),
            connected: nsh_core::prelude::computed(|| true),
            link_phase: nsh_core::prelude::computed(|| LinkPhase::Connected),
            visible: nsh_core::prelude::computed(|| true),
            focused: nsh_core::prelude::computed(|| true),
            window_foreground: nsh_core::prelude::computed(|| true),
            maximized: nsh_core::prelude::computed(|| false),
            bounds: nsh_core::prelude::computed(|| None),
            header_visible: nsh_core::prelude::computed(|| true),
            clip_scope: nsh_core::prelude::computed(|| None),
            leaf_id: nsh_core::prelude::computed(|| None),
            connection_epoch: nsh_core::prelude::computed(|| 0),
            active_resource: nsh_core::prelude::computed(|| None),
            placements: nsh_core::prelude::computed(Vec::new),
            leaves: nsh_core::prelude::computed(Vec::new),
            visible_resources: nsh_core::prelude::computed(Vec::new),
            tucked_resources: nsh_core::prelude::computed(Vec::new),
            stage_placements: nsh_core::prelude::computed(Vec::new),
            workspace_id: nsh_core::prelude::computed(|| None),
            locale,
            font_tokens: nsh_core::prelude::computed(FontTokens::default),
        }
    }
}

/// Everything behind the bridge that the frame shares across instances.
#[derive(Clone)]
pub struct HostDependencies {
    pub commands: Rc<dyn Fn(HostCommand)>,
    pub daemon: DaemonBridge,
    pub native: NativeHost,
    pub workers: Rc<RefCell<WorkerRegistry>>,
    pub events: EventBus,
    pub requests: RequestBus,
    pub guards: GuardArbitrator,
    pub demands: DemandLedger,
    pub services: ServiceContainer,
    pub open_panels: Rc<RefCell<HashMap<ResourceKey, OpenPanelSummary>>>,
}

impl HostDependencies {
    pub fn new(commands: Rc<dyn Fn(HostCommand)>) -> Self {
        Self {
            commands,
            daemon: DaemonBridge::disconnected(),
            native: NativeHost::new(),
            workers: Rc::new(RefCell::new(WorkerRegistry::new())),
            events: EventBus::new(),
            requests: RequestBus::new(),
            guards: GuardArbitrator::new(),
            demands: DemandLedger::new(),
            services: ServiceContainer::new(),
            open_panels: Rc::new(RefCell::new(HashMap::new())),
        }
    }

    /// Attach the client's one generic backend transport.
    pub fn with_daemon(mut self, daemon: DaemonBridge) -> Self {
        self.daemon = daemon;
        self
    }
}

/// The per-instance gateway handed to a provider when it instantiates.
#[derive(Clone)]
pub struct HostBridge {
    pub snapshot: HostSnapshot,
    saved_label: Option<String>,
    restored: bool,
    dependencies: Rc<HostDependencies>,
}

impl HostBridge {
    pub fn new(snapshot: HostSnapshot, dependencies: HostDependencies) -> Self {
        Self {
            snapshot,
            saved_label: None,
            restored: false,
            dependencies: Rc::new(dependencies),
        }
    }

    /// Attach the persisted label restored for this instance from the layout.
    pub fn with_saved_label(mut self, label: Option<String>) -> Self {
        self.saved_label = label;
        self
    }

    /// Mark this instance as rebuilt from a persisted layout.
    pub fn with_restored(mut self, restored: bool) -> Self {
        self.restored = restored;
        self
    }

    /// The opaque persisted label restored for this instance, when present.
    pub fn saved_label(&self) -> Option<&str> {
        self.saved_label.as_deref()
    }

    /// Whether the frame created this instance from a persisted layout.
    pub fn restored(&self) -> bool {
        self.restored
    }

    /// Client direction: one strong intent.
    pub fn dispatch(&self, command: HostCommand) {
        (self.dependencies.commands)(command);
    }

    /// The one generic backend channel.
    pub fn daemon(&self) -> &DaemonBridge {
        &self.dependencies.daemon
    }

    /// The frame's native body registry.
    pub fn native(&self) -> &NativeHost {
        &self.dependencies.native
    }

    /// The worker registry plugins install their background halves into.
    pub fn workers(&self) -> Rc<RefCell<WorkerRegistry>> {
        self.dependencies.workers.clone()
    }

    /// Broadcast a fact to every plugin subscribed to its topic.
    pub fn emit_event(&self, event: DomainEvent) {
        self.dependencies.events.publish(event);
    }

    pub fn subscribe_event(
        &self,
        topic: &'static str,
        handler: impl Fn(&Value) + 'static,
    ) -> EventSubscription {
        self.dependencies.events.subscribe(topic, handler)
    }

    /// Register the one handler that answers a question type.
    pub fn request<E: 'static, R: 'static>(&self, handler: Rc<dyn Fn(&E) -> R>) {
        self.dependencies.requests.request(handler);
    }

    /// Ask a question and take its answer.
    pub fn ask<E: 'static, R: 'static>(&self, question: &E) -> Option<R> {
        self.dependencies.requests.ask(question)
    }

    pub fn answers<E: 'static>(&self) -> bool {
        self.dependencies.requests.answers::<E>()
    }

    /// Hold an input/focus guard; releasing is dropping the lease.
    pub fn acquire_guard(&self, kind: GuardKind) -> GuardLease {
        self.dependencies.guards.acquire(kind)
    }

    /// Declare a backend subscription while `active` is true.
    pub fn declare_demand(&self, key: DemandKey, active: Memo<bool>) -> DemandHandle {
        self.dependencies.demands.declare(key, active)
    }

    /// A narrow backend port registered by the composition root.
    pub fn service<T: 'static>(&self) -> Option<Rc<T>> {
        self.dependencies.services.service::<T>()
    }

    pub fn guards(&self) -> &GuardArbitrator {
        &self.dependencies.guards
    }

    pub fn events(&self) -> &EventBus {
        &self.dependencies.events
    }

    pub fn demands(&self) -> &DemandLedger {
        &self.dependencies.demands
    }

    pub fn services(&self) -> &ServiceContainer {
        &self.dependencies.services
    }

    /// Look up neutral tab presentation for a currently open sidebar-listed panel.
    pub fn open_panel_summary(&self, resource: &ResourceKey) -> Option<OpenPanelSummary> {
        self.dependencies
            .open_panels
            .borrow()
            .get(resource)
            .cloned()
    }
}

/// Drawer width context built from a snapshot, for providers that want to
/// reuse the frame's own inputs.
pub fn width_context(
    snapshot: &HostSnapshot,
    viewport_width: f32,
    has_open_kind: impl Fn(&'static str) -> bool + 'static,
) -> DrawerWidthContext {
    DrawerWidthContext::new(viewport_width, snapshot.maximized.get(), has_open_kind)
}

/// A policy that always answers the same range.
pub fn fixed_width_policy(range: DrawerWidthRange) -> WidthPolicy {
    Rc::new(move |_| range)
}

#[cfg(test)]
pub(crate) fn test_snapshot() -> HostSnapshot {
    use morino_domain::settings::locale::SupportedLocale;
    use nsh_core::prelude::{ReadSignal, SignalEquals, computed, signal_with};

    let locale: ReadSignal<Rc<RefCell<I18n>>> = signal_with(
        Rc::new(RefCell::new(I18n::new(SupportedLocale::default()))),
        SignalEquals::Never,
    )
    .read_only();
    HostSnapshot {
        compact: computed(|| false),
        single_pane: computed(|| false),
        keyboard_visible: computed(|| false),
        connected: computed(|| true),
        link_phase: computed(|| LinkPhase::Connected),
        visible: computed(|| true),
        focused: computed(|| true),
        window_foreground: computed(|| true),
        maximized: computed(|| false),
        bounds: computed(|| Some([0.0, 0.0, 1280.0, 800.0])),
        header_visible: computed(|| true),
        clip_scope: computed(|| Some([0.0, 0.0, 1280.0, 800.0])),
        leaf_id: computed(|| Some(0)),
        connection_epoch: computed(|| 0),
        active_resource: computed(|| None),
        placements: computed(Vec::new),
        leaves: computed(Vec::new),
        visible_resources: computed(Vec::new),
        tucked_resources: computed(Vec::new),
        stage_placements: computed(Vec::new),
        workspace_id: computed(|| Some("workspace".to_owned())),
        locale,
        font_tokens: computed(FontTokens::default),
    }
}

#[cfg(test)]
pub(crate) fn test_snapshot_with_compact(compact: Memo<bool>) -> HostSnapshot {
    let mut snapshot = test_snapshot();
    snapshot.compact = compact;
    snapshot
}
