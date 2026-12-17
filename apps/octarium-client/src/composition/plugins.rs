//! Built-in Surface feature plugin catalog and worker registration.

use octarium_ui_surface::{frame::FrameServices, plugin::PluginRegistry};

/// Install the built-in feature plugins and register their backend workers.
pub(crate) fn install_plugins(
    registry: &mut PluginRegistry,
    services: &FrameServices,
    settings: octarium_ui_settings::view::panel::SettingsPanel,
) {
    let sessions = octarium_ui_sessions::surface::SessionsPlugin::new();
    sessions.register_worker::<crate::RemoteWorkspace>(
        &mut services.workers.borrow_mut(),
        services.demands.clone(),
    );
    let terminal = octarium_ui_terminal::surface::TerminalPlugin::new();
    terminal.register_worker::<crate::RemoteWorkspace>(&mut services.workers.borrow_mut());
    let files = octarium_ui_files::surface::FilesPlugin::new();
    files.register_worker::<crate::RemoteWorkspace, _>(
        &mut services.workers.borrow_mut(),
        crate::persistence::preferences::ClientDraftPersistenceHost,
    );
    let git = octarium_ui_git::surface::GitPlugin::new();
    git.register_worker(&mut services.workers.borrow_mut(), services.demands.clone());
    let browser = octarium_ui_browser::surface::BrowserPlugin::new();
    let plugins: Vec<Result<(), octarium_ui_surface::plugin::RegistryError>> = vec![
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
        .install(&octarium_ui_settings::surface::SettingsPlugin::new(
            settings,
        ))
        .expect("the settings plugin is unique");
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use nsh_core::{ApproxTextEngine, Core, Points, Size, element::Root, prelude::*};

    use super::*;

    thread_local! {
        static VERIFIED: Cell<bool> = const { Cell::new(false) };
    }

    #[component]
    fn PluginProbe() -> impl IntoElement {
        let settings = octarium_ui_settings::view::panel::SettingsPanel::new(Err("offline".into()));
        let mut registry = PluginRegistry::new();
        let services = FrameServices::default();
        let router = octarium_ui_surface::plugin::RpcRouter::new();
        services.services.register(std::rc::Rc::new(router.clone()));
        services.services.register(std::rc::Rc::new(
            octarium_ui_core::ipc::request::WorkspaceRequestLane::new(|_| None),
        ));

        install_plugins(&mut registry, &services, settings);

        assert_eq!(registry.plugin_count(), 6);
        for kind in [
            octarium_ui_terminal::surface::TERMINAL_KIND,
            octarium_ui_files::surface::FILE_KIND,
            octarium_ui_files::surface::FILES_DRAWER_KIND,
            octarium_ui_git::surface::GIT_KIND,
            octarium_ui_git::surface::GIT_DRAWER_KIND,
            octarium_ui_browser::surface::BROWSER_KIND,
            octarium_ui_sessions::surface::SESSION_KIND,
            octarium_ui_sessions::surface::LOCAL_DRAFT_KIND,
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
        for drawer in [
            octarium_ui_files::surface::FILES_DRAWER_KIND,
            octarium_ui_git::surface::GIT_DRAWER_KIND,
        ] {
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
            std::rc::Rc::new(std::cell::RefCell::new(octarium_i18n::I18n::new(
                Default::default(),
            ))),
            SignalEquals::Never,
        )
        .read_only();
        let frame = octarium_ui_surface::frame::FrameState::new(
            registry,
            octarium_ui_surface::plugin::HostSnapshot::new(copy),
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
