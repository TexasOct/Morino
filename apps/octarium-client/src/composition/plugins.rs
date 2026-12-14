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
mod tests;
