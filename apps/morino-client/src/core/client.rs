//! The single client business core shared by the Rust NSH shell and TSX shell.
//!
//! Both hosts initialize the same connection, Rust plugin runtime/worker table,
//! service container, surface frame and command/event/demand/guard buses here.
//! Hosts only provide presentation/front-end state around this core.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use morino_domain::settings::locale::SupportedLocale;
use morino_i18n::I18n;
use morino_plugin_sdk::RustPluginRegistry;
use morino_ui_core::runtime::activity::{ClientActivityMode, PlatformSignal};
use morino_ui_core::runtime::{
    scope::{ScopeStamp, SurfaceUpdates},
    worker::WorkerPlugin,
};
use morino_ui_kit::{
    design::breakpoint::{COMPACT, MOBILE_TYPING_KEYBOARD, SINGLE_PANE},
    occlusion::Occlusion,
};
use morino_ui_settings::{surface::SettingsPlugin, view::panel::SettingsPanel};
use morino_ui_surface::{
    frame::{FrameLayoutDocument, FrameServices, FrameState, WorkspaceFrame},
    plugin::{HostAgentsCache, HostSnapshot, LinkPhase, PluginRegistry, start_workers},
};
use morino_ui_workspace::{
    hosts::{HostConnectionPhase, selected_link_phase},
    snapshot::Snapshot,
};
use nsh_core::prelude::*;

use crate::{
    composition::{
        daemon_bridge::bridge,
        plugins::{ClientPluginInstall, install_builtin_backends, install_builtin_client_plugins},
        services::install_connection_services,
    },
    runtime::Connection,
};

use super::surface::{HostViewUpdate, SurfaceCore};

mod host_agents_sync;
mod layout_lifecycle;
pub(crate) mod system_notifications;
pub(crate) mod toasts;

pub(crate) type Locale = ReadSignal<Rc<RefCell<I18n>>>;

/// Presentation facts both hosts feed into the shared HostSnapshot.
#[derive(Clone, Copy)]
pub(crate) struct HostUiSignals {
    pub width: Signal<f32>,
    pub height: Signal<f32>,
    pub window_foreground: Signal<bool>,
    pub compact: Memo<bool>,
    pub single_pane: Memo<bool>,
    pub keyboard_visible: Memo<bool>,
    pub(crate) compact_override: Signal<Option<bool>>,
    pub(crate) single_pane_override: Signal<Option<bool>>,
    pub(crate) keyboard_signal: Signal<bool>,
    pub(crate) keyboard_override: Signal<Option<bool>>,
    /// Shell command wake counter. Shared by every host adapter.
    pub wake: Signal<u64>,
    /// Bumped whenever a RightDrawer instance is mounted on the core owner.
    pub drawer_version: Signal<u64>,
}

impl HostUiSignals {
    pub(crate) fn new() -> Self {
        let width = signal(1180.0);
        let height = signal(780.0);
        let window_foreground = signal(true);
        let compact_override = signal::<Option<bool>>(None);
        let single_pane_override = signal::<Option<bool>>(None);
        let keyboard_signal = signal(false);
        let keyboard_override = signal::<Option<bool>>(None);
        let compact = computed(move || {
            compact_override.get().unwrap_or_else(|| {
                idiom() == nsh_core::platform::Idiom::Phone || width.get() <= COMPACT
            })
        });
        let single_pane = computed(move || {
            single_pane_override.get().unwrap_or_else(|| {
                idiom() == nsh_core::platform::Idiom::Phone || width.get() <= SINGLE_PANE
            })
        });
        let keyboard_visible = computed(move || {
            keyboard_override.get().unwrap_or_else(|| {
                keyboard_signal.get() || keyboard_height().0 > MOBILE_TYPING_KEYBOARD
            })
        });
        let wake = signal(0_u64);
        let drawer_version = signal(0_u64);
        Self {
            width,
            height,
            window_foreground,
            compact,
            single_pane,
            keyboard_visible,
            compact_override,
            single_pane_override,
            keyboard_signal,
            keyboard_override,
            wake,
            drawer_version,
        }
    }

    pub(crate) fn new_headless() -> Self {
        let width = signal(1180.0);
        let height = signal(780.0);
        let window_foreground = signal(true);
        let compact_override = signal::<Option<bool>>(Some(false));
        let single_pane_override = signal::<Option<bool>>(Some(false));
        let keyboard_signal = signal(false);
        let keyboard_override = signal::<Option<bool>>(Some(false));
        let compact = computed(move || compact_override.get().unwrap_or(false));
        let single_pane = computed(move || single_pane_override.get().unwrap_or(false));
        let keyboard_visible = computed(move || keyboard_override.get().unwrap_or(false));
        let wake = signal(0_u64);
        let drawer_version = signal(0_u64);
        Self {
            width,
            height,
            window_foreground,
            compact,
            single_pane,
            keyboard_visible,
            compact_override,
            single_pane_override,
            keyboard_signal,
            keyboard_override,
            wake,
            drawer_version,
        }
    }
}

/// Generic host assembly for the desktop client.
///
/// Kept public inside the crate so both the shell and TSX adapters observe the
/// exact same plugin runtime and service container.
pub(crate) struct AppHost {
    pub(crate) registry: PluginRegistry,
    pub(crate) services: FrameServices,
}

fn base_registry() -> PluginRegistry {
    PluginRegistry::new()
}

fn frame_from_parts(
    registry: PluginRegistry,
    snapshot: HostSnapshot,
    services: FrameServices,
    viewport: [f32; 4],
) -> WorkspaceFrame {
    WorkspaceFrame::new(FrameState::new(registry, snapshot, services, viewport))
}

impl AppHost {
    /// A host with every built-in plugin (backend + Surface + worker) installed
    /// from the single generated plugin table.
    pub(crate) fn new(settings: SettingsPanel) -> (Self, RustPluginRegistry) {
        let mut rust_plugins = RustPluginRegistry::default();
        let mut registry = base_registry();
        let services = FrameServices::default();
        Occlusion::install();
        super::preferences::provide(&settings);
        registry
            .install(&SettingsPlugin::new(settings))
            .expect("the core settings plugin is installed once");
        let mut install_ctx = ClientPluginInstall {
            backends: &mut rust_plugins,
            surface: &mut registry,
            services: &services,
        };
        install_builtin_client_plugins(&mut install_ctx);
        (Self { registry, services }, rust_plugins)
    }

    pub(crate) fn on_command(&mut self, wake: impl Fn() + 'static) {
        self.services.command_wake = Some(Rc::new(wake));
    }

    pub(crate) fn register_service<T: 'static>(&self, service: Rc<T>) {
        self.services.services.register(service);
    }

    /// Build the frame this host mounts.
    pub(crate) fn into_frame(self, snapshot: HostSnapshot, viewport: [f32; 4]) -> WorkspaceFrame {
        frame_from_parts(self.registry, snapshot, self.services, viewport)
    }

    /// Build a frame and restore only the current surface schema.
    ///
    /// Invalid JSON and older schemas are deliberately ignored so a damaged
    /// or stale layout cannot prevent the workspace from opening.
    #[allow(dead_code)]
    pub(crate) fn into_frame_with_layout(
        self,
        snapshot: HostSnapshot,
        viewport: [f32; 4],
        saved: Option<&str>,
    ) -> WorkspaceFrame {
        let mut frame = self.into_frame(snapshot, viewport);
        if let Some(saved) = saved
            && let Ok(document) = FrameLayoutDocument::from_json(saved)
        {
            let _ = frame.restore_layout(&document);
        }
        frame
    }
}

#[derive(Clone)]
pub(crate) struct ClientLink {
    pub model: Signal<Snapshot>,
    pub latest: Rc<RefCell<Snapshot>>,
    pub connection: Option<Rc<Connection>>,
}

impl ClientLink {
    pub(crate) fn new(
        model: Signal<Snapshot>,
        initial: Snapshot,
        connection: Option<Rc<Connection>>,
    ) -> Self {
        Self {
            model,
            latest: Rc::new(RefCell::new(initial)),
            connection,
        }
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        self.latest.borrow().clone()
    }

    pub(crate) fn with_snapshot<R>(&self, f: impl FnOnce(&Snapshot) -> R) -> R {
        let snap = self.latest.borrow();
        f(&snap)
    }
}

/// One workspace-scoped resource exposed by a Rust plugin provider to TSX.
#[derive(Clone, Debug, PartialEq, JsObject)]
pub struct WorkspaceResourceView {
    /// Serialized resource address (`kind:key`).
    pub resource_key: String,
    /// Provider kind.
    pub kind: String,
    /// Provider-owned resource key.
    pub key: String,
    /// User-facing tab/session title.
    pub title: String,
    /// Shared icon semantic name.
    pub icon: String,
    /// Status light label (`normal`, `running`, `done`, `error`).
    pub status: String,
    /// Whether the resource needs attention.
    pub attention: bool,
}

/// Per-`ClientCore` bridge subscription flags and projection deduplication
/// caches. Scoped to the core instance so replacing or dropping `ClientCore`
/// never leaves stale `thread_local!` shadow state behind.
#[derive(Default)]
pub(crate) struct BridgeState {
    pub(crate) workspace_loop_started: std::cell::Cell<bool>,
    pub(crate) preferences_state_started: std::cell::Cell<bool>,
    pub(crate) settings_nav_started: std::cell::Cell<bool>,
    pub(crate) notifications_center_started: std::cell::Cell<bool>,
    pub(crate) notification_center:
        RefCell<Option<Rc<system_notifications::NotificationCenterService>>>,
    pub(crate) updates_attached: std::cell::Cell<bool>,
    pub(crate) last_surface_rev: std::cell::Cell<Option<u64>>,
    pub(crate) close_poll_active: std::cell::Cell<bool>,
    pub(crate) last_workspace_statuses:
        RefCell<Option<morino_ui_surface::frame::WorkspaceStatusRollup>>,
    pub(crate) last_vcs_summaries: RefCell<
        Option<
            std::collections::HashMap<
                morino_api::WorkspaceKey,
                morino_ui_surface::plugin::WorkspaceVcsSummary,
            >,
        >,
    >,
}

/// The single process-local business core.
pub(crate) struct ClientCore {
    pub(crate) link: ClientLink,
    pub(crate) surface: Rc<SurfaceCore>,
    #[allow(dead_code)]
    pub(crate) updates: Rc<SurfaceUpdates>,
    pub(crate) locale_cell: Rc<RefCell<I18n>>,
    pub(crate) settings: Option<SettingsPanel>,
    pub(crate) updates_service: Option<crate::updates::Updates>,
    pub(crate) presentation: Option<morino_ui_core::store::ClientStore>,
    pub(crate) syntax: Option<morino_ui_syntax::service::SyntaxService>,
    pub(crate) rust_plugins: RustPluginRegistry,
    pub(crate) host_ui: HostUiSignals,
    pub(crate) drag: crate::platform::host::Drag,
    pub(crate) activity_mode: Signal<String>,
    pub(crate) occlusion: RefCell<Option<Occlusion>>,
    pub(crate) modal_lease: RefCell<Option<morino_ui_kit::occlusion::Lease>>,
    pub(crate) startup_effects_installed: std::cell::Cell<bool>,
    pub(crate) _power_guard: RefCell<Option<crate::platform::power::PowerGuard>>,
    pub(crate) bridge: BridgeState,
    pub(crate) headless: bool,
}

/// Installs NSH's Tokio runtime handle as the client's shared async runtime.
pub(crate) fn adopt_nsh_runtime() {
    if crate::async_runtime::is_initialized() {
        return;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    drop(nsh_core::element::blocking(move || {
        let _ = tx.send(tokio::runtime::Handle::current());
    }));
    if let Ok(handle) = rx.recv() {
        crate::async_runtime::install_shared_handle(handle);
    }
}

thread_local! {
    static CURRENT_CORE: RefCell<Option<Rc<ClientCore>>> = const { RefCell::new(None) };
    static TSX_CORE_OWNER: RefCell<Option<Owner>> = const { RefCell::new(None) };
    static HEADLESS_RUNTIME: nsh_core::element::Runtime = Default::default();
}

pub(crate) fn with_headless_runtime<R>(f: impl FnOnce() -> R) -> R {
    HEADLESS_RUNTIME.with(|runtime| {
        let _entered = runtime.enter();
        f()
    })
}

fn with_live_core_owner<R>(f: impl FnOnce() -> R) -> R {
    if Owner::current().is_live() {
        f()
    } else {
        // TSX module calls (`MorinoPreferences.state` / `MorinoRuntime.start`)
        // execute outside any component root, so `Owner::current()` is unowned
        // (`is_live() == false`). Give the shared core and every plugin worker
        // that captures `Owner::current()` (for example Files mutation dialogs
        // and Sessions rename state) a long-lived root owner.
        let (owner, result) = nsh_core::element::create_root(f);
        TSX_CORE_OWNER.with(|slot| *slot.borrow_mut() = Some(owner));
        result
    }
}

fn activity_tag(mode: ClientActivityMode) -> &'static str {
    match mode {
        ClientActivityMode::ForegroundActive => "foregroundActive",
        ClientActivityMode::VisibleUnfocused => "visibleUnfocused",
        ClientActivityMode::Background => "background",
        ClientActivityMode::SystemSuspended => "systemSuspended",
    }
}

fn encode_activity_atomic(mode: ClientActivityMode) -> u8 {
    match mode {
        ClientActivityMode::ForegroundActive => 0,
        ClientActivityMode::VisibleUnfocused => 1,
        ClientActivityMode::Background => 2,
        ClientActivityMode::SystemSuspended => 3,
    }
}

fn decode_activity_atomic(value: u8) -> Option<ClientActivityMode> {
    match value {
        0 => Some(ClientActivityMode::ForegroundActive),
        1 => Some(ClientActivityMode::VisibleUnfocused),
        2 => Some(ClientActivityMode::Background),
        3 => Some(ClientActivityMode::SystemSuspended),
        _ => None,
    }
}

fn publish_activity(mode: Signal<String>, value: ClientActivityMode) {
    let tag = activity_tag(value).to_owned();
    if mode.get_untracked() != tag {
        mode.set(tag);
    }
}

fn map_nsh_network_kind(
    kind: nsh_core::platform::NetworkKind,
) -> morino_ui_core::runtime::activity::NetworkKind {
    match kind {
        nsh_core::platform::NetworkKind::Unknown => {
            morino_ui_core::runtime::activity::NetworkKind::Unknown
        }
        nsh_core::platform::NetworkKind::None => {
            morino_ui_core::runtime::activity::NetworkKind::Offline
        }
        nsh_core::platform::NetworkKind::Wifi => {
            morino_ui_core::runtime::activity::NetworkKind::Wifi
        }
        nsh_core::platform::NetworkKind::Cellular => {
            morino_ui_core::runtime::activity::NetworkKind::Cellular
        }
        nsh_core::platform::NetworkKind::Wired => {
            morino_ui_core::runtime::activity::NetworkKind::Wired
        }
        nsh_core::platform::NetworkKind::Other => {
            morino_ui_core::runtime::activity::NetworkKind::Other
        }
        _ => morino_ui_core::runtime::activity::NetworkKind::Unknown,
    }
}

fn install_activity_policy(
    host_ui: &HostUiSignals,
    activity_mode: Signal<String>,
    surface: Rc<SurfaceCore>,
    connection: Rc<Connection>,
) {
    let foreground = host_ui.window_foreground;
    let prev_lifecycle = std::cell::Cell::new(nsh_core::element::lifecycle());
    let prev_activity = std::cell::Cell::new(None::<ClientActivityMode>);
    let background_tasks = Rc::new(crate::platform::background::BackgroundTaskController::new(
        connection.platform_signal_sender(),
    ));
    let cleanup_tasks = background_tasks.clone();
    cleanup(move || cleanup_tasks.end_current());
    let policy = morino_ui_core::runtime::activity::PlatformSyncPolicy::current();
    let net_connection = connection.clone();
    effect(move || {
        let phase = nsh_core::element::lifecycle();
        let was_active = prev_lifecycle.replace(phase) == nsh_core::platform::Lifecycle::Active;
        if was_active
            && matches!(
                phase,
                nsh_core::platform::Lifecycle::Inactive | nsh_core::platform::Lifecycle::Background
            )
        {
            surface.flush_persistence();
            crate::core::process::flush_preferences(Duration::from_millis(500));
            if let Ok(presentation) = crate::core::process::presentation_store() {
                let _ = presentation.flush(Duration::from_millis(500));
            }
        }
        let active = phase == nsh_core::platform::Lifecycle::Active
            && nsh_core::element::desktop::window_state()
                .is_none_or(|window| window.focused && window.visible && !window.minimized);
        let mode = match phase {
            nsh_core::platform::Lifecycle::Background => ClientActivityMode::Background,
            nsh_core::platform::Lifecycle::Inactive => {
                if nsh_core::element::desktop::window_state()
                    .is_none_or(|window| window.visible && !window.minimized)
                {
                    ClientActivityMode::VisibleUnfocused
                } else {
                    ClientActivityMode::Background
                }
            }
            nsh_core::platform::Lifecycle::Active => {
                if active {
                    ClientActivityMode::ForegroundActive
                } else {
                    ClientActivityMode::VisibleUnfocused
                }
            }
        };
        let previous_mode = prev_activity.replace(Some(mode));
        if previous_mode != Some(mode) {
            if mode == ClientActivityMode::Background {
                if let Some(grace) = policy.background_park_grace {
                    let generation = connection.next_background_generation();
                    background_tasks.begin(generation, grace);
                }
            } else if matches!(
                mode,
                ClientActivityMode::ForegroundActive | ClientActivityMode::VisibleUnfocused
            ) {
                background_tasks.end_current();
            }
            connection.send_platform_signal(PlatformSignal::Activity(mode));
            nsh_core::element::spawn(async move {
                publish_activity(activity_mode, mode);
            });
        }
        if !was_active && phase == nsh_core::platform::Lifecycle::Active {
            connection.probe_offline_daemons();
        }
        if foreground.get_untracked() != active {
            nsh_core::element::spawn(async move {
                if foreground.get_untracked() != active {
                    foreground.set(active);
                }
            });
        }
    });

    let prev_network = std::cell::Cell::new(None::<nsh_core::platform::NetworkKind>);
    let net_generation = std::cell::Cell::new(0u64);
    effect(move || {
        let network = nsh_core::element::network();
        let prev = prev_network.replace(Some(network.kind));
        if let Some(previous_kind) = prev
            && previous_kind != network.kind
        {
            let generation = net_generation.get().wrapping_add(1);
            net_generation.set(generation);
            net_connection.send_platform_signal(PlatformSignal::Network(
                morino_ui_core::runtime::activity::NetworkChange {
                    generation,
                    kind: map_nsh_network_kind(network.kind),
                    interface_changed: true,
                },
            ));
        }
    });
}

impl ClientCore {
    /// Starts the one shared core for this process.
    ///
    /// This is the only place that opens the daemon `Connection`, installs the
    /// Rust plugin runtime/workers and creates the surface `FrameState`. Hosts
    /// pass only their preference-backed settings/services registrar.
    pub(crate) fn start(
        settings: SettingsPanel,
        locale: Locale,
        locale_cell: Rc<RefCell<I18n>>,
        local_ready: Arc<AtomicBool>,
        syntax: Option<morino_ui_syntax::service::SyntaxService>,
        register_services: impl FnOnce(&AppHost),
    ) -> Rc<Self> {
        let host_ui = HostUiSignals::new();
        let drag = crate::platform::host::Drag::install();
        let activity_mode = signal(activity_tag(ClientActivityMode::ForegroundActive).to_owned());
        let core_settings = settings.clone();
        let (mut host, rust_plugins) = AppHost::new(settings);
        host.register_service(Rc::new(HostAgentsCache::new()));
        let occlusion = use_context::<Occlusion>();
        let wake = host_ui.wake;
        host.on_command(move || wake.update(|n| *n = n.wrapping_add(1)));
        register_services(&host);

        let mut snapshot = HostSnapshot::new(locale);
        snapshot.compact = host_ui.compact;
        snapshot.single_pane = host_ui.single_pane;
        snapshot.keyboard_visible = host_ui.keyboard_visible;
        snapshot.window_foreground = computed(move || host_ui.window_foreground.get());

        let initial_snapshot = Snapshot::connecting(1);
        let model = signal(initial_snapshot.clone());
        let latest = Rc::new(RefCell::new(initial_snapshot));
        let display_workspace_scope = signal::<Option<String>>(None);
        snapshot.connected = computed(move || model.with(|m| m.connected));
        snapshot.link_phase = computed(move || {
            model.with(|m| match selected_link_phase(m) {
                HostConnectionPhase::Connected => LinkPhase::Connected,
                HostConnectionPhase::Syncing => LinkPhase::Syncing,
                HostConnectionPhase::Connecting => LinkPhase::Connecting,
                HostConnectionPhase::Reconnecting => LinkPhase::Reconnecting,
                HostConnectionPhase::Disconnected | HostConnectionPhase::Unsupported => {
                    LinkPhase::Disconnected
                }
            })
        });
        snapshot.connection_epoch = computed(move || model.with(|m| m.request));
        snapshot.workspace_id = computed(move || {
            model
                .with(|m| {
                    m.selected
                        .as_ref()
                        .and_then(|key| serde_json::to_string(key).ok())
                })
                .or_else(|| display_workspace_scope.get())
        });

        if super::process::is_test_runner() {
            latest.borrow_mut().status = morino_ui_workspace::snapshot::Status::NoWorkspaces;
            model.update(|m| m.status = morino_ui_workspace::snapshot::Status::NoWorkspaces);
            let frame = Rc::new(RefCell::new(host.into_frame(snapshot, [0.0; 4])));
            let core = Rc::new(Self {
                link: ClientLink {
                    model,
                    latest,
                    connection: None,
                },
                surface: Rc::new(SurfaceCore::with_display_workspace_scope(
                    frame,
                    locale_cell.clone(),
                    display_workspace_scope,
                )),
                updates: Rc::new(SurfaceUpdates::default()),
                locale_cell,
                settings: Some(core_settings),
                updates_service: None,
                presentation: None,
                syntax: syntax.clone(),
                rust_plugins,
                host_ui,
                drag: drag.clone(),
                activity_mode,
                occlusion: RefCell::new(occlusion),
                modal_lease: RefCell::new(None),
                startup_effects_installed: std::cell::Cell::new(false),
                _power_guard: RefCell::new(None),
                bridge: BridgeState::default(),
                headless: false,
            });
            return Self::publish(core);
        }

        #[cfg(any(target_os = "ios", target_os = "android"))]
        if super::process::offline_preview() {
            latest.borrow_mut().status = morino_ui_workspace::snapshot::Status::NoWorkspaces;
            model.update(|m| m.status = morino_ui_workspace::snapshot::Status::NoWorkspaces);
            let frame = Rc::new(RefCell::new(host.into_frame(snapshot, [0.0; 4])));
            let core = Rc::new(Self {
                link: ClientLink {
                    model,
                    latest,
                    connection: None,
                },
                surface: Rc::new(SurfaceCore::with_display_workspace_scope(
                    frame,
                    locale_cell.clone(),
                    display_workspace_scope,
                )),
                updates: Rc::new(SurfaceUpdates::default()),
                locale_cell,
                settings: Some(core_settings),
                updates_service: None,
                presentation: None,
                syntax: syntax.clone(),
                rust_plugins,
                host_ui,
                drag: drag.clone(),
                activity_mode,
                occlusion: RefCell::new(occlusion),
                modal_lease: RefCell::new(None),
                startup_effects_installed: std::cell::Cell::new(false),
                _power_guard: RefCell::new(None),
                bridge: BridgeState::default(),
                headless: false,
            });
            return Self::publish(core);
        }

        #[cfg(target_os = "macos")]
        let profile = super::process::startup_profile();
        #[cfg(not(target_os = "macos"))]
        let profile = None;

        let updates = Rc::new(SurfaceUpdates::default());
        let services = host.services.services.clone();
        services.register(updates.clone());
        let registry = std::mem::take(&mut *host.services.workers.borrow_mut());
        let result = Connection::start(
            super::process::profile(),
            profile,
            local_ready,
            Box::new(move |env, _, workers| {
                let (kept, plugins) = start_workers::<Box<dyn WorkerPlugin>>(
                    registry,
                    Rc::new(env.clone()),
                    services,
                );
                for plugin in plugins {
                    workers.register(plugin);
                }
                cleanup(move || {
                    for (_, handle) in kept {
                        handle.shutdown();
                    }
                });
                Ok(())
            }),
        );
        let connection = match result {
            Ok(connection) => Rc::new(connection),
            Err(error) => {
                let message = error.to_string();
                latest.borrow_mut().error = Some(message.clone());
                model.update(|m| m.error = Some(message));
                let frame = Rc::new(RefCell::new(host.into_frame(snapshot, [0.0; 4])));
                let core = Rc::new(Self {
                    link: ClientLink {
                        model,
                        latest,
                        connection: None,
                    },
                    surface: Rc::new(SurfaceCore::with_display_workspace_scope(
                        frame,
                        locale_cell.clone(),
                        display_workspace_scope,
                    )),
                    updates,
                    locale_cell,
                    settings: Some(core_settings),
                    updates_service: None,
                    presentation: None,
                    syntax: syntax.clone(),
                    rust_plugins,
                    host_ui,
                    drag: drag.clone(),
                    activity_mode,
                    occlusion: RefCell::new(occlusion),
                    modal_lease: RefCell::new(None),
                    startup_effects_installed: std::cell::Cell::new(false),
                    _power_guard: RefCell::new(None),
                    bridge: BridgeState::default(),
                    headless: false,
                });
                return Self::publish(core);
            }
        };
        host.services.daemon = bridge(&connection, model, &host.services.services);
        install_connection_services(&host.services, &connection, model);
        let localized = connection.clone();
        effect(move || localized.set_locale(locale.with(|i18n| i18n.borrow().locale())));
        let reader = connection.clone();
        let wake = connection.model_wake();
        let poll_updates = updates.clone();
        let last_activity = Rc::new(std::cell::Cell::new(std::time::Instant::now()));
        let poll_activity = last_activity.clone();
        let poll_latest = latest.clone();
        let native_activity =
            Arc::new(std::sync::atomic::AtomicU8::new(u8::MAX));
        let poll_native_activity = native_activity.clone();
        let poll = Rc::new(move || {
            batch(|| {
                let raw = poll_native_activity.swap(u8::MAX, std::sync::atomic::Ordering::AcqRel);
                if let Some(mode) = decode_activity_atomic(raw) {
                    publish_activity(activity_mode, mode);
                }
                if let Some(next) = reader.take() {
                    poll_activity.set(std::time::Instant::now());
                    *poll_latest.borrow_mut() = next.clone();
                    model.set(next);
                }
                let scope = {
                    let m = poll_latest.borrow();
                    ScopeStamp {
                        request: m.request,
                        service: m.service.clone().filter(|_| m.connected),
                        workspace: m.selected.clone(),
                    }
                };
                poll_updates.poll(&scope);
            });
        });
        let notified = poll.clone();
        let wake_activity = last_activity.clone();
        let task = spawn(async move {
            loop {
                wake.notified().await;
                wake_activity.set(std::time::Instant::now());
                notified();
            }
        });
        // A native edit and a contended mailbox need a retry even without a
        // new daemon snapshot. Poll quickly right after activity, then back
        // off past NSH's 1s idle-GC/raster-pool quiet window when idle.
        let retry_poll = poll.clone();
        let retry_activity = last_activity;
        let retry_task = spawn(async move {
            loop {
                let delay = if retry_activity.get().elapsed() < Duration::from_millis(400) {
                    Duration::from_millis(32)
                } else {
                    Duration::from_millis(1500)
                };
                nsh_core::element::timer(delay).await;
                retry_poll();
            }
        });
        let stopping = connection.clone();
        cleanup(move || {
            task.cancel();
            retry_task.cancel();
            stopping.stop();
        });

        let frame = Rc::new(RefCell::new(host.into_frame(snapshot, [0.0; 4])));
        let surface = Rc::new(SurfaceCore::with_display_workspace_scope(
            frame,
            locale_cell.clone(),
            display_workspace_scope,
        ));
        install_activity_policy(&host_ui, activity_mode, surface.clone(), connection.clone());
        let send_signal = connection.platform_signal_sender();
        let power_guard = crate::platform::power::install(move |signal| {
            let encoded = match signal {
                PlatformSignal::Activity(mode) => encode_activity_atomic(mode),
                PlatformSignal::PowerSleeping => {
                    encode_activity_atomic(ClientActivityMode::SystemSuspended)
                }
                _ => u8::MAX,
            };
            if encoded != u8::MAX {
                native_activity.store(encoded, std::sync::atomic::Ordering::Release);
            }
            send_signal(signal);
        });
        let core = Rc::new(Self {
            link: ClientLink {
                model,
                latest,
                connection: Some(connection),
            },
            surface,
            updates,
            locale_cell,
            settings: Some(core_settings),
            updates_service: None,
            presentation: None,
            syntax: syntax.clone(),
            rust_plugins,
            host_ui,
            drag,
            activity_mode,
            occlusion: RefCell::new(occlusion),
            modal_lease: RefCell::new(None),
            startup_effects_installed: std::cell::Cell::new(false),
            _power_guard: RefCell::new(Some(power_guard)),
            bridge: BridgeState::default(),
            headless: false,
        });
        Self::publish(core)
    }

    fn publish(core: Rc<Self>) -> Rc<Self> {
        let ptr = Rc::as_ptr(&core);
        CURRENT_CORE.with(|slot| *slot.borrow_mut() = Some(core.clone()));
        if !core.headless {
            cleanup(move || {
                CURRENT_CORE.with(|slot| {
                    let mut slot = slot.borrow_mut();
                    if slot
                        .as_ref()
                        .is_some_and(|current| std::ptr::eq(Rc::as_ptr(current), ptr))
                    {
                        *slot = None;
                    }
                });
            });
        }
        core
    }

    fn boot_desktop_with_startup_navigation(auto_select_workspace: bool) -> Rc<ClientCore> {
        adopt_nsh_runtime();
        nsh_core::element::set_tokens(morino_ui_kit::style::tokens());
        let updates = super::updates::install();
        let ready = Arc::new(AtomicBool::new(false));
        let toasts =
            toasts::WindowToasts::with_observer(Rc::new(crate::logging::ui_feedback));
        let installed = super::preferences::install(ready.clone(), toasts);
        let copy = installed.copy;
        let presentation = if super::process::is_test_runner() {
            None
        } else {
            match super::process::presentation_store() {
                Ok(store) => Some(store),
                Err(error) => {
                    eprintln!("Presentation store unavailable: {error}");
                    None
                }
            }
        };
        let mut core = Self::start(
            installed.settings.clone(),
            copy,
            installed.locale_cell.clone(),
            ready,
            installed.syntax.clone(),
            |host| installed.register_services(host, presentation.as_ref()),
        );
        // Attach shared startup services before publishing/installing effects.
        if let Some(owned) = Rc::get_mut(&mut core) {
            owned.updates_service = Some(updates.clone());
            owned.presentation = presentation.clone();
        }
        if let (Some(connection), Some(store)) = (&core.link.connection, &presentation) {
            connection.install_presentation_store(store.clone());
        }
        let layout_store = core.layout_store();
        core.surface.install_layout_store(layout_store);
        core.install_startup_effects_with_options(auto_select_workspace);
        core
    }

    /// Installs shared startup effects once per process core: layout preload,
    /// workspace prewarm, saved-workspace navigation, stale layout pruning and
    /// reactive mobile drawer layout sync.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn install_startup_effects(&self) {
        self.install_startup_effects_with_options(true);
    }

    fn install_startup_effects_with_options(&self, auto_select_workspace: bool) {
        if self.startup_effects_installed.replace(true) {
            return;
        }
        let (initial_active_workspace, _initial_layouts) = self.surface.load_layout_documents();
        self.surface.restore_startup_layout();
        if let Some(connection) = &self.link.connection {
            connection.prewarm_after_window_layout();
        }
        let display_workspace_scope = self.surface.display_workspace_scope_signal();
        let startup_model = self.link.model;
        effect(move || {
            if startup_model.with(|m| m.selected.is_some()) {
                untracked(|| display_workspace_scope.set(None));
            }
        });
        layout_lifecycle::install_core_layout_pruning(&self.link, &self.surface);
        crate::core::surface::install_surface_sync(&self.link, &self.surface);
        host_agents_sync::install_host_agents_sync(&self.link, &self.surface);
        let notification_center = system_notifications::install_system_notifications(
            &self.link,
            &self.surface,
            &self.host_ui,
            self.activity_mode,
            self.settings.as_ref(),
            self.locale_cell.clone(),
        );
        *self.bridge.notification_center.borrow_mut() = notification_center;
        if auto_select_workspace {
            layout_lifecycle::install_core_startup_navigation(
                &self.link,
                &self.surface,
                self.presentation.clone(),
                initial_active_workspace,
            );
        }
        let mobile_device = crate::ipc::surface::client_form_factor()
            == morino_domain::workspace::ClientFormFactor::Mobile;
        let frame = self.surface.frame.clone();
        let sync_compact = self.host_ui.compact;
        let sync_single = self.host_ui.single_pane;
        frame
            .borrow_mut()
            .state_mut()
            .set_mobile_drawer_layout(mobile_device || sync_compact.get_untracked());
        let initialized = std::cell::Cell::new(false);
        effect(move || {
            let compact = sync_compact.get();
            sync_single.get();
            if !initialized.replace(true) {
                return;
            }
            untracked(|| {
                if let Ok(mut borrowed) = frame.try_borrow_mut() {
                    borrowed
                        .state_mut()
                        .set_mobile_drawer_layout(mobile_device || compact);
                }
            });
        });
    }

    /// Starts the shared core for the TSX host if no host has done so yet.
    pub(crate) fn ensure_for_tsx() -> Rc<Self> {
        if let Some(core) = Self::current()
            && !core.headless
        {
            return core;
        }
        let is_test = super::process::is_test_runner() || cfg!(test);
        let core = with_live_core_owner(|| Self::boot_desktop_with_startup_navigation(!is_test));
        if is_test {
            core.surface.reset_surface(None);
        }
        core
    }

    /// Returns the shared core, creating a headless surface-only core when a
    /// pure frontend test asks the surface bridge before any host started.
    ///
    /// Production callers always converge on the one real core; only the
    /// isolated NSH test runner uses the headless surface bootstrap.
    pub(crate) fn ensure_surface() -> Rc<Self> {
        if let Some(core) = Self::current() {
            return core;
        }
        if !super::process::is_test_runner() {
            return Self::ensure_for_tsx();
        }
        with_headless_runtime(|| {
            let locale_cell = Rc::new(RefCell::new(I18n::new(SupportedLocale::default())));
            let locale = signal_with(locale_cell.clone(), SignalEquals::Never).read_only();
            let host_ui = HostUiSignals::new_headless();
            let mut rust_plugins = RustPluginRegistry::default();
            install_builtin_backends(&mut rust_plugins);
            let registry = base_registry();
            let mut snapshot = HostSnapshot::new(locale);
            snapshot.compact = host_ui.compact;
            snapshot.single_pane = host_ui.single_pane;
            snapshot.keyboard_visible = host_ui.keyboard_visible;
            snapshot.window_foreground = computed(move || host_ui.window_foreground.get());
            let initial_snapshot = Snapshot::connecting(1);
            let headless_model = signal(initial_snapshot.clone());
            let display_workspace_scope = signal::<Option<String>>(None);
            snapshot.workspace_id = computed(move || {
                headless_model
                    .with(|m| {
                        m.selected
                            .as_ref()
                            .and_then(|key| serde_json::to_string(key).ok())
                    })
                    .or_else(|| display_workspace_scope.get())
            });
            let services = FrameServices::default();
            services.services.register(Rc::new(HostAgentsCache::new()));
            let frame = Rc::new(RefCell::new(frame_from_parts(
                registry, snapshot, services, [0.0; 4],
            )));
            let core = Rc::new(Self {
                link: ClientLink::new(headless_model, initial_snapshot, None),
                surface: Rc::new(SurfaceCore::with_display_workspace_scope(
                    frame,
                    locale_cell.clone(),
                    display_workspace_scope,
                )),
                updates: Rc::new(SurfaceUpdates::default()),
                locale_cell,
                settings: None,
                updates_service: None,
                presentation: None,
                syntax: None,
                rust_plugins,
                host_ui,
                drag: crate::platform::host::Drag::headless(),
                activity_mode: signal(
                    activity_tag(ClientActivityMode::ForegroundActive).to_owned(),
                ),
                occlusion: RefCell::new(None),
                modal_lease: RefCell::new(None),
                startup_effects_installed: std::cell::Cell::new(false),
                _power_guard: RefCell::new(None),
                bridge: BridgeState::default(),
                headless: true,
            });
            Self::publish(core)
        })
    }

    /// The process-local shared core, when a host has initialized it.
    pub(crate) fn current() -> Option<Rc<Self>> {
        CURRENT_CORE.with(|slot| slot.borrow().clone())
    }

    pub(crate) fn active_connection() -> Option<Rc<Connection>> {
        Self::current().and_then(|core| core.link.connection.clone())
    }

    pub(crate) fn latest_snapshot() -> Option<Snapshot> {
        Self::current()
            .filter(|core| {
                !core.headless
                    && (core.link.connection.is_some() || core.bridge.workspace_loop_started.get())
            })
            .map(|core| core.link.snapshot())
    }

    pub(crate) fn with_latest_snapshot<R>(f: impl FnOnce(Option<&Snapshot>) -> R) -> R {
        match Self::current().filter(|core| {
            !core.headless
                && (core.link.connection.is_some() || core.bridge.workspace_loop_started.get())
        }) {
            Some(core) => core.link.with_snapshot(|m| f(Some(m))),
            None => f(None),
        }
    }

    /// Updates the shared reactive agent-config cache for one daemon backend.
    pub(crate) fn update_host_agents(&self, backend: &str, snapshot: serde_json::Value) {
        let cache = {
            let Ok(frame) = self.surface.frame.try_borrow() else {
                return;
            };
            frame
                .state()
                .services()
                .services
                .service::<HostAgentsCache>()
        };
        if let Some(cache) = cache {
            batch(|| {
                cache.set(backend, snapshot);
                self.surface.notify_mutation();
                crate::bridge::notify_host_agents_revision();
            });
        }
    }

    /// Returns or installs the single shared window-level `Occlusion` owner.
    pub(crate) fn ensure_occlusion(&self) -> Occlusion {
        let owner = if let Some(existing) = *self.occlusion.borrow() {
            provide_context(existing);
            existing
        } else {
            let owner = use_context::<Occlusion>().unwrap_or_else(Occlusion::install);
            provide_context(owner);
            *self.occlusion.borrow_mut() = Some(owner);
            owner
        };
        if self.modal_lease.borrow().is_none() {
            let lease = morino_ui_kit::occlusion::Lease::for_owner(owner);
            lease.set(crate::bridge::occlusion::has_modal_reason());
            *self.modal_lease.borrow_mut() = Some(lease);
        }
        owner
    }

    /// Synchronizes TSX `modal:*` occlusion leases into the shared Rust
    /// `Occlusion` owner without blocking overlay drawers (`overlay-drawer`).
    pub(crate) fn sync_modal_occlusion(&self) {
        if let Some(lease) = self.modal_lease.borrow().as_ref() {
            lease.set(crate::bridge::occlusion::has_modal_reason());
        }
    }

    #[cfg(test)]
    pub(crate) fn set_current_for_test(core: Option<Rc<Self>>) {
        CURRENT_CORE.with(|slot| *slot.borrow_mut() = core);
    }

    /// Stores the latest host view geometry; applied on the UI interval.
    pub(crate) fn queue_host_view(&self, update: HostViewUpdate) {
        self.surface.queue_host_view(update);
    }

    /// Stores the latest TSX frame lane dimensions; applied on the UI interval.
    pub(crate) fn queue_frame_size(&self, width: f32, height: f32) {
        self.surface.queue_frame_size(width, height);
    }

    pub(crate) fn layout_store(&self) -> Option<crate::persistence::layout::SurfaceLayoutStore> {
        self.surface.layout_store()
    }

    pub(crate) fn has_workspace(&self) -> bool {
        self.surface.has_workspace()
    }

    pub(crate) fn workspace_resources(&self, kind: &str) -> Vec<WorkspaceResourceView> {
        self.surface.workspace_resources(kind)
    }
}

#[cfg(test)]
mod tests;
