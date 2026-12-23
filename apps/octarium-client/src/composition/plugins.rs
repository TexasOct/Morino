//! Built-in Surface feature plugin catalog and worker registration.

use octarium_ui_browser::surface::BrowserPlugin;
use octarium_ui_files::surface::FilesPlugin;
use octarium_ui_git::surface::GitPlugin;
use octarium_ui_sessions::surface::SessionsPlugin;
use octarium_ui_settings::{surface::SettingsPlugin, view::panel::SettingsPanel};
use octarium_ui_surface::{
    frame::FrameServices,
    plugin::{PluginRegistry, RegistryError},
};
use octarium_ui_terminal::surface::TerminalPlugin;

use crate::{RemoteWorkspace, persistence::preferences::ClientDraftPersistenceHost};

/// Install the built-in feature plugins and register their backend workers.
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
        result.expect("the built-in catalog is unique");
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

    use nsh_core::{ApproxTextEngine, Core, Points, Size, element::Root, prelude::*};
    use octarium_i18n::I18n;
    use octarium_ui_browser::surface::BROWSER_KIND;
    use octarium_ui_core::ipc::request::WorkspaceRequestLane;
    use octarium_ui_files::surface::{FILE_KIND, FILES_DRAWER_KIND};
    use octarium_ui_git::surface::{GIT_DRAWER_KIND, GIT_KIND};
    use octarium_ui_sessions::surface::SESSION_KIND;
    use octarium_ui_settings::view::panel::SettingsPanel;
    use octarium_ui_surface::{
        frame::FrameState,
        plugin::{HostSnapshot, RpcRouter},
    };
    use octarium_ui_terminal::surface::TERMINAL_KIND;

    use super::*;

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
            octarium_ui_settings::surface::SETTINGS_KIND,
        ] {
            assert!(
                registry.provider(kind).is_some(),
                "missing provider for {kind}"
            );
        }
        assert!(
            registry
                .provider(octarium_ui_sessions::surface::SUBAGENTS_DRAWER_KIND)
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
            !drawer_ids.contains(&octarium_ui_sessions::surface::SUBAGENTS_DRAWER_KIND),
            "subagents right drawer must stay unregistered"
        );

        let workers = services.workers.borrow();
        for worker in [
            "octarium.sessions",
            "octarium.terminal",
            "octarium.files",
            "octarium.git",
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
                .contains::<octarium_ui_surface::plugin::ClientPreferencesService>()
        );
        assert!(
            services
                .services
                .contains::<octarium_ui_kit::file_links::FileOpenHost>()
        );
        assert!(
            services
                .services
                .contains::<octarium_ui_text::markdown::ImageSourceHost>()
        );
        assert!(router.has_call("browser.links"));
        assert_eq!(frame.mount_shell_overlays().len(), 3);
        assert!(
            frame
                .registry()
                .descriptor(octarium_ui_settings::surface::SETTINGS_KIND)
                .expect("settings descriptor")
                .occludes_native
        );

        VERIFIED.with(|verified| verified.set(true));
        view()
    }

    #[test]
    fn install_plugins_registers_builtin_catalog_workers_and_services() {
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
