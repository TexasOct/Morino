//! L2 Rust Plugin SDK for Morino backend and native-surface plugins.
//!
//! Pure-Rust plugins register from the client's Rust entry and declare their
//! panel/command manifest here. Hybrid plugins are registered from TSX through
//! the client's single plugin registry; their Rust backend only supplies
//! runtime capabilities, native modules and hooks, while the UI manifest stays
//! in TSX.

use nsh_core::{element::Registry, prelude::*};

pub mod context;
pub mod contracts;
pub mod i18n;
pub mod native;

pub use context::RustHostContext;
pub use contracts::{
    ActionKind, AddMenuSection, CloseChoice, HostSummary, LifecycleEvent, PaneHeaderDividerMode,
    PanelDragPolicy, PanelMountMode, PanelSlot, PanelStatus, PreferenceAppearance, ProjectSummary,
    SettingsCategoryKind, SplitEdge, ToastLevel, WindowCloseKind, WorkspaceSnapshot,
    WorkspaceSummary,
};
pub use morino_i18n::plugin_messages;
pub use native::NativeComponentRegistrar;

/// Shared plugin SDK contracts exported as `morino-plugin-sdk/native`.
#[nsh_core::prelude::native_module("morino-plugin-sdk/native")]
pub fn native(registry: &mut Registry) {
    contracts::register(registry);
    i18n::register(registry);
}

/// Minimal backend capability descriptor exposed to TSX for optional Rust validation.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct RustBackendDescriptor {
    /// Unique Rust plugin backend identifier.
    pub id: String,
    /// User-facing plugin name declared by the Rust plugin.
    pub name: String,
    /// Whether this backend is a pure-Rust plugin registered from the Rust entry.
    pub pure_rust: bool,
    /// Capability tokens supplied by this Rust backend.
    pub capabilities: Vec<String>,
    /// Panels declared by a pure-Rust plugin manifest.
    pub panels: Vec<RustPanelDescriptor>,
    /// Commands declared by a pure-Rust plugin manifest.
    pub commands: Vec<RustCommandDescriptor>,
}

/// One panel declared by a pure-Rust plugin without a TSX manifest.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct RustPanelDescriptor {
    /// Panel kind used by the layout persistence and registry.
    pub kind: String,
    /// Panel title shown in the tab strip.
    pub title: String,
    /// Icon key resolved through the shared icon registry.
    pub icon: String,
    /// Surface slot (`tiling`, `rightDrawer`, or `mainPage`).
    pub slot: String,
    /// Mount mode (`inline` or `retained`).
    pub mount_mode: String,
    /// Whether this panel is a primary tiling candidate.
    pub primary_candidate: bool,
    /// Whether this single-instance panel should be reused.
    pub singleton: bool,
    /// Whether the panel requires its Rust backend at runtime.
    pub requires_backend: bool,
    /// Whether the panel occludes native views while mounted.
    pub occludes_native: bool,
    /// Header divider style (`hairline` or `none`).
    pub header_divider: String,
    /// Whether layout persistence includes this panel.
    pub persisted: bool,
}

/// One command declared by a pure-Rust plugin manifest.
#[derive(Debug, Clone, Default, PartialEq, JsObject)]
pub struct RustCommandDescriptor {
    /// Command identifier routed back to `MorinoRustPlugin::invoke`.
    pub id: String,
    /// Command title shown in menus and command lists.
    pub title: String,
    /// Optional keyboard shortcut.
    pub shortcut: Option<String>,
}

/// Decision returned by a Rust plugin backend before closing a panel instance.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct CloseCheckResult {
    /// Either `direct` (close immediately) or `confirm` (ask user first).
    pub kind: String,
    /// Confirmation message displayed when `kind == "confirm"`.
    pub prompt: Option<String>,
}

/// Result of a synchronous RPC call from TSX into a Rust plugin backend.
#[derive(Debug, Clone, PartialEq, JsObject)]
pub struct PluginInvokeResult {
    /// Whether the Rust backend handled the action without error.
    pub ok: bool,
    /// JSON-encoded result payload (empty object on failure).
    pub data_json: String,
    /// Optional human-readable error message when `ok` is false.
    pub error: Option<String>,
}

/// Unified contract implemented by every Tier 2 / Tier 3 Rust plugin backend.
pub trait MorinoRustPlugin {
    /// Stable unique plugin identifier (matches `definePlugin({ rustBackend: { id } })`).
    fn id(&self) -> &'static str;

    /// User-facing plugin name (defaults to the id).
    fn name(&self) -> String {
        self.id().to_owned()
    }

    /// Capability tokens supplied by this Rust backend.
    fn capabilities(&self) -> Vec<String>;

    /// Whether this plugin is registered by the Rust entry rather than TSX.
    fn pure_rust(&self) -> bool {
        false
    }

    /// Panel manifest for a pure-Rust plugin; hybrid plugins keep this empty.
    fn panels(&self) -> Vec<RustPanelDescriptor> {
        Vec::new()
    }

    /// Command manifest for a pure-Rust plugin; hybrid plugins keep this empty.
    fn commands(&self) -> Vec<RustCommandDescriptor> {
        Vec::new()
    }

    /// Registers this plugin's typed NSH `#[module]` / `#[class]` exports.
    fn register_native_modules(&self, _registry: &mut Registry) {}

    /// Registers this plugin's platform native views (`NativeComponent`) on the host.
    fn register_native_components(&self, _registrar: &mut NativeComponentRegistrar<'_>) {}

    /// Handles lightweight host-routed synchronous actions.
    fn invoke(
        &self,
        action: &str,
        _workspace_key: Option<&str>,
        _payload_json: &str,
    ) -> Result<String, String> {
        Err(format!(
            "plugin '{}' does not handle action '{action}'",
            self.id()
        ))
    }

    /// Checks whether a panel instance may close directly or needs confirmation.
    fn check_close(&self, _resource_id: &str) -> CloseCheckResult {
        CloseCheckResult {
            kind: "direct".to_owned(),
            prompt: None,
        }
    }

    /// Receives panel lifecycle transitions (`shown`, `hidden`, `disposed`).
    fn on_lifecycle(&self, _resource_id: &str, _event: &str) {}
}

/// Rust backend table for one host runtime.
///
/// Pure-Rust plugins surface as plugin entries through [`MorinoRustPlugin::pure_rust`];
/// hybrid backends support TSX-registered plugins without becoming a second
/// plugin catalog.
#[derive(Default)]
pub struct RustPluginRegistry {
    plugins: Vec<Box<dyn MorinoRustPlugin>>,
}

impl RustPluginRegistry {
    /// Creates an empty Rust plugin registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs one plugin crate's Rust backend implementation.
    pub fn install(&mut self, plugin: Box<dyn MorinoRustPlugin>) -> &mut Self {
        self.plugins.push(plugin);
        self
    }

    /// Registers every installed plugin's typed NSH modules on `registry`.
    pub fn register_native_modules(&self, registry: &mut Registry) {
        for plugin in &self.plugins {
            plugin.register_native_modules(registry);
        }
    }

    /// Registers every installed plugin's platform native components on `registrar`.
    pub fn register_native_components(&self, registrar: &mut NativeComponentRegistrar<'_>) {
        for plugin in &self.plugins {
            plugin.register_native_components(registrar);
        }
    }

    /// Returns minimal id + capability descriptors for all installed Rust backends.
    pub fn backends(&self) -> Vec<RustBackendDescriptor> {
        self.plugins
            .iter()
            .map(|plugin| RustBackendDescriptor {
                id: plugin.id().to_owned(),
                name: plugin.name(),
                pure_rust: plugin.pure_rust(),
                capabilities: plugin.capabilities(),
                panels: plugin.panels(),
                commands: plugin.commands(),
            })
            .collect()
    }

    /// Dispatches a synchronous action to the named plugin backend.
    pub fn invoke(
        &self,
        plugin_id: &str,
        action: &str,
        workspace_key: Option<&str>,
        payload_json: &str,
    ) -> PluginInvokeResult {
        let Some(plugin) = self.plugins.iter().find(|entry| entry.id() == plugin_id) else {
            return PluginInvokeResult {
                ok: false,
                data_json: "{}".to_owned(),
                error: Some(format!("unknown Rust plugin backend '{plugin_id}'")),
            };
        };
        match plugin.invoke(action, workspace_key, payload_json) {
            Ok(data_json) => PluginInvokeResult {
                ok: true,
                data_json,
                error: None,
            },
            Err(error) => PluginInvokeResult {
                ok: false,
                data_json: "{}".to_owned(),
                error: Some(error),
            },
        }
    }

    /// Queries the owning plugin before closing a panel instance.
    pub fn check_close(&self, plugin_id: &str, resource_id: &str) -> CloseCheckResult {
        let Some(plugin) = self.plugins.iter().find(|entry| entry.id() == plugin_id) else {
            return CloseCheckResult {
                kind: "direct".to_owned(),
                prompt: None,
            };
        };
        plugin.check_close(resource_id)
    }

    /// Delivers a panel lifecycle transition (`shown`, `hidden`, `disposed`).
    pub fn notify_lifecycle(&self, plugin_id: &str, resource_id: &str, event: &str) {
        if let Some(plugin) = self.plugins.iter().find(|entry| entry.id() == plugin_id) {
            plugin.on_lifecycle(resource_id, event);
        }
    }
}
