//! Thin bridge exposing the client's Rust backend runtime to TSX.
//!
//! Built-in backends are installed through the unified table in
//! [`crate::composition::plugins::install_builtin_backends`]. TSX mirrors
//! pure-Rust entries and registers hybrid/pure-TSX UI through
//! `views/plugins/registry.ts`.

use morino_plugin_sdk::{
    CloseCheckResult, PluginInvokeResult, RustBackendDescriptor, RustPluginRegistry,
};
use morino_ui_surface::frame::close::CloseKind;
use nsh_core::{element::Registry, prelude::*};

thread_local! {
    // Only used before ClientCore starts, to install plugin native modules.
    static REGISTRY: RustPluginRegistry = build_registry();
}

fn with_core_registry<R>(f: impl FnOnce(&RustPluginRegistry) -> R) -> R {
    if let Some(core) = crate::core::client::ClientCore::current() {
        f(&core.rust_plugins)
    } else {
        REGISTRY.with(f)
    }
}

fn build_registry() -> RustPluginRegistry {
    morino_ui_core::runtime::scope::install_workspace_resolver(
        super::runtime::resolve_workspace_access,
    );
    let mut registry = RustPluginRegistry::default();
    crate::composition::plugins::install_builtin_backends(&mut registry);
    registry
}

/// Registers every installed plugin crate's typed NSH modules on `registry`.
pub(crate) fn register_native_modules(registry: &mut Registry) {
    REGISTRY.with(|catalog| catalog.register_native_modules(registry));
}

/// Registers platform native views supplied by installed Rust plugins.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub(crate) fn register_native_components(
    registrar: &mut morino_plugin_sdk::NativeComponentRegistrar<'_>,
) {
    REGISTRY.with(|catalog| catalog.register_native_components(registrar));
}

/// Host runtime exposing Rust backend capabilities, close custody, and lifecycle hooks.
#[module]
pub struct MorinoPlugins;

#[module]
impl MorinoPlugins {
    /// Lists minimal id + capability descriptors for all installed Rust backends.
    pub fn list_backends() -> Vec<RustBackendDescriptor> {
        with_core_registry(RustPluginRegistry::backends)
    }

    /// Dispatches a lightweight synchronous action to the owning Rust plugin backend.
    pub fn invoke(
        plugin_id: String,
        action: String,
        workspace_key: Option<String>,
        payload_json: String,
    ) -> PluginInvokeResult {
        with_core_registry(|catalog| {
            catalog.invoke(&plugin_id, &action, workspace_key.as_deref(), &payload_json)
        })
    }

    /// Queries the owning Rust plugin backend and live surface instance before closing.
    pub fn check_close(plugin_id: String, resource_id: String) -> CloseCheckResult {
        if let Some(core) = crate::core::client::ClientCore::current() {
            let backend_kinds: Vec<String> = with_core_registry(|catalog| {
                catalog
                    .backends()
                    .into_iter()
                    .find(|backend| backend.id == plugin_id)
                    .map(|backend| backend.panels.into_iter().map(|panel| panel.kind).collect())
                    .unwrap_or_default()
            });
            let run = || {
                let frame = core.surface.frame.borrow();
                let state = frame.state();
                let exact = state.instances().find(|instance| {
                    instance.key.resource.to_string() == resource_id
                        || instance.key.resource.key == resource_id
                });
                let fallback = if exact.is_none() && !backend_kinds.is_empty() {
                    state
                        .instances()
                        .filter(|instance| backend_kinds.iter().any(|kind| kind == instance.kind))
                        .max_by_key(|instance| instance.last_active_seq)
                } else {
                    None
                };
                let instance = exact.or(fallback)?;
                match instance.instance.close_kind() {
                    CloseKind::Direct => Some(CloseCheckResult {
                        kind: "direct".to_owned(),
                        prompt: None,
                    }),
                    CloseKind::Confirm(prompt) | CloseKind::Decide(prompt) => {
                        let mut copy = core.locale_cell.borrow_mut();
                        let mut text = copy.render(&prompt.title);
                        if let Some(detail) = &prompt.detail {
                            let detail = copy.render(detail);
                            if !detail.is_empty() {
                                text.push_str("\n\n");
                                text.push_str(&detail);
                            }
                        }
                        drop(copy);
                        Some(CloseCheckResult {
                            kind: "confirm".to_owned(),
                            prompt: Some(text),
                        })
                    }
                }
            };
            if let Some(result) = if core.headless {
                crate::core::client::with_headless_runtime(run)
            } else {
                run()
            } {
                return result;
            }
        }
        with_core_registry(|catalog| catalog.check_close(&plugin_id, &resource_id))
    }

    /// Delivers a panel lifecycle transition (`shown`, `hidden`, `disposed`) to its Rust backend.
    pub fn notify_lifecycle(plugin_id: String, resource_id: String, event: String) {
        with_core_registry(|catalog| catalog.notify_lifecycle(&plugin_id, &resource_id, &event));
    }
}
