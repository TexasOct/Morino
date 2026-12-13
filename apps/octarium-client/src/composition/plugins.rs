//! Built-in Surface feature plugin catalog and worker registration.

use std::{rc::Rc, sync::Arc};

use nsh_core::prelude::computed;
use octarium_domain::settings::fonts::FontTarget;
use octarium_ui_surface::{
    frame::FrameServices,
    plugin::{HostBridge, PluginRegistry},
};

/// Install the built-in feature plugins and register their backend workers.
/// Returns an installer for post-frame shared services (such as workspace links and media).
pub(crate) fn install_plugins(
    registry: &mut PluginRegistry,
    services: &FrameServices,
    settings: octarium_ui_settings::view::panel::SettingsPanel,
    file_tree_preferences: Option<Arc<dyn octarium_ui_files::runtime::FileTreePreferencesStore>>,
) -> Box<dyn FnOnce(HostBridge)> {
    let terminal_family = settings.font_family(FontTarget::Terminal);
    let terminal_typography = settings.terminal_typography();
    let terminal_font = computed(move || {
        let (size, line_height) = terminal_typography.get();
        octarium_ui_terminal::view::TerminalFont {
            family: Some(terminal_family.get()),
            size: Some(f64::from(size)),
            line_height_scale: line_height,
        }
    });
    services
        .services
        .register(Rc::new(octarium_ui_terminal::surface::TerminalFontService(
            terminal_font,
        )));
    services
        .services
        .register(Rc::new(octarium_ui_files::surface::FileFontService(
            settings.font_family(FontTarget::File),
        )));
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
        file_tree_preferences,
    );
    let git = octarium_ui_git::surface::GitPlugin::new();
    git.register_worker(&mut services.workers.borrow_mut(), services.demands.clone());
    let browser = octarium_ui_browser::surface::BrowserPlugin::new();
    services
        .services
        .register(Rc::new(octarium_ui_browser::surface::BrowserStateService(
            browser.state(),
        )));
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
    Box::new(move |host| {
        files.install_link_services(host);
    })
}
