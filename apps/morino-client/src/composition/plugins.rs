//! Rust plugin runtime composition.
//!
//! The single plugin registry lives in TSX (`views/plugins/registry.ts`). This
//! module supplies two Rust-side entry roles:
//! - pure-Rust plugins installed by the Rust entry;
//! - backend, Surface provider and worker runtime support for hybrid plugins
//!   whose plugin entries are registered from TSX.

use morino_plugin_sdk::RustPluginRegistry;
use morino_ui_browser::BrowserPlugin;
use morino_ui_files::surface::FilesPlugin;
use morino_ui_git::surface::GitPlugin;
use morino_ui_sessions::surface::SessionsPlugin;
use morino_ui_settings::{surface::SettingsPlugin, view::panel::SettingsPanel};
use morino_ui_surface::{
    frame::FrameServices,
    plugin::{PluginRegistry, RegistryError},
};
use morino_ui_terminal::surface::TerminalPlugin;

use crate::{RemoteWorkspace, persistence::preferences::ClientDraftPersistenceHost};

/// Rust entry: installs plugins that have no TSX manifest.
pub(crate) fn install_rust_plugins(registry: &mut RustPluginRegistry) {
    registry.install(morino_ui_rust_demo::rust_plugin());
}

/// Installs the Rust backend table for one host runtime: pure-Rust plugins plus
/// runtime backends for the hybrid plugins registered from TSX.
pub(crate) fn install_backend_plugins(registry: &mut RustPluginRegistry) {
    install_rust_plugins(registry);
    registry
        .install(morino_ui_sessions::rust_plugin())
        .install(morino_ui_files::rust_plugin())
        .install(morino_ui_git::rust_plugin())
        .install(morino_ui_terminal::rust_plugin())
        .install(morino_ui_browser::rust_plugin())
        .install(morino_ui_settings::rust_plugin());
}

/// Installs Surface providers and workers for the hybrid plugins registered
/// from TSX. These are runtime supports, not plugin-catalog entries.
pub(crate) fn install_plugins(
    registry: &mut PluginRegistry,
    services: &FrameServices,
    settings: SettingsPanel,
) {
    let sessions = SessionsPlugin::new();
    sessions.register_worker::<RemoteWorkspace>(
        &mut services.workers.borrow_mut(),
        services.demands.clone(),
    );
    let terminal = TerminalPlugin::new();
    terminal.register_worker::<RemoteWorkspace>(&mut services.workers.borrow_mut());
    let files = FilesPlugin::new();
    files.register_worker::<RemoteWorkspace, _>(
        &mut services.workers.borrow_mut(),
        ClientDraftPersistenceHost,
    );
    let git = GitPlugin::new();
    git.register_worker(&mut services.workers.borrow_mut(), services.demands.clone());
    let browser = BrowserPlugin::new();
    let plugins: Vec<Result<(), RegistryError>> = vec![
        registry.install(&terminal),
        registry.install(&files),
        registry.install(&git),
        registry.install(&browser),
        registry.install(&sessions),
    ];
    for result in plugins {
        result.expect("each built-in Surface plugin is unique");
    }
    registry
        .install(&SettingsPlugin::new(settings))
        .expect("the settings plugin is unique");
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use morino_i18n::I18n;
    use morino_ui_browser::BROWSER_KIND;
    use morino_ui_core::ipc::request::WorkspaceRequestLane;
    use morino_ui_files::surface::{FILE_KIND, FILES_DRAWER_KIND};
    use morino_ui_git::surface::{GIT_DRAWER_KIND, GIT_KIND};
    use morino_ui_sessions::surface::SESSION_KIND;
    use morino_ui_settings::view::panel::SettingsPanel;
    use morino_ui_surface::{
        frame::FrameState,
        plugin::{HostSnapshot, RpcRouter},
    };
    use morino_ui_terminal::surface::TERMINAL_KIND;
    use nsh_core::{ApproxTextEngine, Core, Points, Size, element::Root, prelude::*};

    use super::*;

    #[test]
    fn backend_plugins_keep_pure_rust_and_hybrid_entries_distinct() {
        let mut registry = RustPluginRegistry::default();
        install_backend_plugins(&mut registry);
        let backends = registry.backends();
        assert_eq!(backends.len(), 7);

        let rust_demo = backends
            .iter()
            .find(|backend| backend.id == "rust-demo")
            .expect("rust-demo backend");
        assert!(rust_demo.pure_rust);
        assert!(!rust_demo.panels.is_empty());

        for id in [
            "sessions", "files", "git", "terminal", "browser", "settings",
        ] {
            let backend = backends
                .iter()
                .find(|backend| backend.id == id)
                .unwrap_or_else(|| panic!("missing {id} backend"));
            assert!(!backend.pure_rust, "{id} must be registered from TSX");
            assert!(
                backend.panels.is_empty() && backend.commands.is_empty(),
                "{id} UI manifest must live in TSX"
            );
        }
    }

    thread_local! {
        static VERIFIED: Cell<bool> = const { Cell::new(false) };
    }

    #[component]
    fn PluginProbe() -> impl IntoElement {
        let settings = SettingsPanel::new(Err("offline".into()));
        let mut registry = PluginRegistry::new();
        let services = FrameServices::default();
        let router = RpcRouter::new();
        services.services.register(Rc::new(router.clone()));
        services
            .services
            .register(Rc::new(WorkspaceRequestLane::new(|_| None)));

        install_plugins(&mut registry, &services, settings);

        assert_eq!(registry.plugin_count(), 6);
        for kind in [
            TERMINAL_KIND,
            FILE_KIND,
            FILES_DRAWER_KIND,
            GIT_KIND,
            GIT_DRAWER_KIND,
            BROWSER_KIND,
            SESSION_KIND,
            morino_ui_settings::surface::SETTINGS_KIND,
        ] {
            assert!(
                registry.provider(kind).is_some(),
                "missing provider for {kind}"
            );
        }
        assert!(
            registry
                .provider(morino_ui_sessions::surface::SUBAGENTS_DRAWER_KIND)
                .is_none(),
            "subagents drawer must not be registered"
        );

        let drawer_ids: Vec<&'static str> =
            registry.drawers().into_iter().map(|spec| spec.id).collect();
        for drawer in [FILES_DRAWER_KIND, GIT_DRAWER_KIND] {
            assert!(
                drawer_ids.contains(&drawer),
                "missing right drawer {drawer} in {drawer_ids:?}"
            );
        }
        assert!(
            !drawer_ids.contains(&morino_ui_sessions::surface::SUBAGENTS_DRAWER_KIND),
            "subagents right drawer must stay unregistered"
        );

        let workers = services.workers.borrow();
        for worker in [
            "morino.sessions",
            "morino.terminal",
            "morino.files",
            "morino.git",
        ] {
            assert!(workers.contains(worker), "missing worker {worker}");
        }
        drop(workers);

        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(Default::default()))),
            SignalEquals::Never,
        )
        .read_only();
        let frame = FrameState::new(
            registry,
            HostSnapshot::new(copy),
            services.clone(),
            [0.0, 0.0, 800.0, 600.0],
        );

        assert!(
            services
                .services
                .contains::<morino_ui_surface::plugin::ClientPreferencesService>()
        );
        assert!(
            services
                .services
                .contains::<morino_ui_kit::file_links::FileOpenHost>()
        );
        assert!(
            services
                .services
                .contains::<morino_ui_text::markdown::ImageSourceHost>()
        );
        assert!(router.has_call("browser.links"));
        assert_eq!(frame.mount_shell_overlays().len(), 3);
        assert!(
            frame
                .registry()
                .descriptor(morino_ui_settings::surface::SETTINGS_KIND)
                .expect("settings descriptor")
                .occludes_native
        );

        VERIFIED.with(|verified| verified.set(true));
        view()
    }

    #[test]
    fn install_plugins_registers_hybrid_surface_support_and_workers() {
        VERIFIED.with(|verified| verified.set(false));
        let size = Size::new(Points(800.0), Points(600.0));
        let mut core = Core::new(ApproxTextEngine, size);
        core.mount_root(&Root::new::<PluginProbe>(|| ()));
        let _ = core.commit();
        assert!(
            VERIFIED.with(Cell::get),
            "PluginProbe component did not mount"
        );
    }
}
