//! Single L5 composition catalog installing all built-in `MorinoRustPlugin`s.

use morino_plugin_sdk::RustPluginRegistry;

/// Installs every built-in Tier 2 / Tier 3 Rust plugin backend into `registry`.
pub(crate) fn install_rust_plugins(registry: &mut RustPluginRegistry) {
    registry
        .install(morino_ui_sessions::rust_plugin())
        .install(morino_ui_files::rust_plugin())
        .install(morino_ui_git::rust_plugin())
        .install(morino_ui_terminal::rust_plugin())
        .install(morino_ui_browser::rust_plugin())
        .install(morino_ui_settings::rust_plugin())
        .install(morino_ui_rust_demo::rust_plugin());
}
