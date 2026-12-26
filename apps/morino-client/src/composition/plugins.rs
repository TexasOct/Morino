//! Unified Rust client plugin runtime composition.
//!
//! Each built-in client plugin owns a single `plugins/<dir>/plugin.toml`.
//! `scripts/sync_client_plugins.py` generates `generated::CLIENT_PLUGINS` from
//! those manifests so Rust backend registration, Surface provider/worker
//! installation, and contract validation all run from one table while keeping
//! `RustPluginRegistry` and `PluginRegistry` distinct at runtime.

mod generated;

use morino_plugin_sdk::{MorinoRustPlugin, RustBackendDescriptor, RustPluginRegistry};
use morino_ui_browser::BrowserPlugin;
use morino_ui_files::surface::FilesPlugin;
use morino_ui_git::surface::GitPlugin;
use morino_ui_sessions::surface::SessionsPlugin;
use morino_ui_settings::{surface::SettingsPlugin, view::panel::SettingsPanel};
use morino_ui_surface::{
    frame::FrameServices,
    plugin::{DrawerWidthContext, MountMode, PluginRegistry, RegistryError, SurfaceSlot},
};
use morino_ui_terminal::surface::TerminalPlugin;

use crate::{RemoteWorkspace, persistence::preferences::ClientDraftPersistenceHost};

/// Classification declared by a plugin's `plugin.toml`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ClientPluginKind {
    Hybrid,
    Rust,
    Tsx,
}

/// Cross-end static panel contract generated from `plugin.toml`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ClientPanelContract {
    pub(crate) kind: &'static str,
    pub(crate) surface_kind: &'static str,
    pub(crate) slot: SurfaceSlot,
    pub(crate) mount_mode: MountMode,
    pub(crate) persisted: bool,
    pub(crate) requires_backend: bool,
    pub(crate) occludes_native: bool,
    pub(crate) primary_candidate: bool,
    pub(crate) singleton: bool,
    pub(crate) listed_in_sidebar: bool,
    pub(crate) close_order_weight: i32,
    pub(crate) header_divider: &'static str,
    #[allow(dead_code)]
    pub(crate) drag_policy: &'static str,
    pub(crate) min_width: f32,
    pub(crate) min_height: f32,
    pub(crate) icon: &'static str,
}

/// Cross-end static right-drawer contract generated from `plugin.toml`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ClientDrawerContract {
    #[allow(dead_code)]
    pub(crate) id: &'static str,
    pub(crate) surface_kind: &'static str,
    pub(crate) order: i32,
    pub(crate) icon: &'static str,
    pub(crate) default_width: f32,
    pub(crate) min_width: f32,
    pub(crate) max_width: f32,
}

/// Static manifest metadata generated from one `plugin.toml`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ClientPluginManifest {
    pub(crate) id: &'static str,
    #[allow(dead_code)]
    pub(crate) name: &'static str,
    pub(crate) kind: ClientPluginKind,
    pub(crate) capabilities: &'static [&'static str],
    pub(crate) panels: &'static [ClientPanelContract],
    pub(crate) drawers: &'static [ClientDrawerContract],
}

/// Context passed to composition-layer Surface/worker installers.
pub(crate) struct ClientPluginInstall<'a> {
    pub(crate) backends: &'a mut RustPluginRegistry,
    pub(crate) surface: &'a mut PluginRegistry,
    pub(crate) services: &'a FrameServices,
    pub(crate) settings: SettingsPanel,
}

/// One row of the generated unified built-in client plugin table.
pub(crate) struct ClientPluginEntry {
    pub(crate) manifest: &'static ClientPluginManifest,
    pub(crate) backend: Option<fn() -> Box<dyn MorinoRustPlugin>>,
    pub(crate) surface_install: Option<fn(&mut ClientPluginInstall<'_>) -> Result<(), RegistryError>>,
}

/// Returns the generated built-in client plugin manifest table.
#[allow(dead_code)]
pub(crate) fn builtin_client_manifests() -> &'static [ClientPluginEntry] {
    generated::CLIENT_PLUGINS
}

fn install_sessions_surface(ctx: &mut ClientPluginInstall<'_>) -> Result<(), RegistryError> {
    let sessions = SessionsPlugin::new();
    sessions.register_worker::<RemoteWorkspace>(
        &mut ctx.services.workers.borrow_mut(),
        ctx.services.demands.clone(),
    );
    ctx.surface.install(&sessions)
}

fn install_files_surface(ctx: &mut ClientPluginInstall<'_>) -> Result<(), RegistryError> {
    let files = FilesPlugin::new();
    files.register_worker::<RemoteWorkspace, _>(
        &mut ctx.services.workers.borrow_mut(),
        ClientDraftPersistenceHost,
    );
    ctx.surface.install(&files)
}

fn install_git_surface(ctx: &mut ClientPluginInstall<'_>) -> Result<(), RegistryError> {
    let git = GitPlugin::new();
    git.register_worker(
        &mut ctx.services.workers.borrow_mut(),
        ctx.services.demands.clone(),
    );
    ctx.surface.install(&git)
}

fn install_terminal_surface(ctx: &mut ClientPluginInstall<'_>) -> Result<(), RegistryError> {
    let terminal = TerminalPlugin::new();
    terminal.register_worker::<RemoteWorkspace>(&mut ctx.services.workers.borrow_mut());
    ctx.surface.install(&terminal)
}

fn install_browser_surface(ctx: &mut ClientPluginInstall<'_>) -> Result<(), RegistryError> {
    let browser = BrowserPlugin::new();
    ctx.surface.install(&browser)
}

fn install_settings_surface(ctx: &mut ClientPluginInstall<'_>) -> Result<(), RegistryError> {
    ctx.surface.install(&SettingsPlugin::new(ctx.settings.clone()))
}

fn slot_str(slot: SurfaceSlot) -> &'static str {
    match slot {
        SurfaceSlot::Tiling => "tiling",
        SurfaceSlot::RightDrawer => "rightDrawer",
        SurfaceSlot::MainPage => "mainPage",
    }
}

fn mount_mode_str(mode: MountMode) -> &'static str {
    match mode {
        MountMode::Inline => "inline",
        MountMode::RetainedLayer => "retained",
    }
}

/// Validates a Rust backend descriptor against its generated `plugin.toml` manifest.
fn validate_backend_against_manifest(
    manifest: &ClientPluginManifest,
    descriptor: &RustBackendDescriptor,
) -> Result<(), String> {
    if descriptor.id != manifest.id {
        return Err(format!(
            "backend id '{}' does not match manifest id '{}'",
            descriptor.id, manifest.id
        ));
    }
    let expect_pure_rust = manifest.kind == ClientPluginKind::Rust;
    if descriptor.pure_rust != expect_pure_rust {
        return Err(format!(
            "plugin '{}': backend pure_rust={} does not match manifest kind {:?}",
            manifest.id, descriptor.pure_rust, manifest.kind
        ));
    }
    for cap in manifest.capabilities {
        if !descriptor.capabilities.iter().any(|c| c == cap) {
            return Err(format!(
                "plugin '{}': backend lacks manifest capability '{cap}'",
                manifest.id
            ));
        }
    }
    match manifest.kind {
        ClientPluginKind::Hybrid => {
            if !descriptor.panels.is_empty() || !descriptor.commands.is_empty() {
                return Err(format!(
                    "hybrid plugin '{}': Rust backend must not declare UI panels or commands",
                    manifest.id
                ));
            }
        }
        ClientPluginKind::Rust => {
            if descriptor.panels.len() != manifest.panels.len() {
                return Err(format!(
                    "pure-Rust plugin '{}': backend declares {} panel(s), manifest declares {}",
                    manifest.id,
                    descriptor.panels.len(),
                    manifest.panels.len()
                ));
            }
            for contract in manifest.panels {
                let panel = descriptor
                    .panels
                    .iter()
                    .find(|p| p.kind == contract.kind)
                    .ok_or_else(|| {
                        format!(
                            "pure-Rust plugin '{}': backend missing panel '{}'",
                            manifest.id, contract.kind
                        )
                    })?;
                if panel.slot != slot_str(contract.slot)
                    || panel.mount_mode != mount_mode_str(contract.mount_mode)
                    || panel.persisted != contract.persisted
                    || panel.requires_backend != contract.requires_backend
                    || panel.occludes_native != contract.occludes_native
                    || panel.primary_candidate != contract.primary_candidate
                    || panel.singleton != contract.singleton
                    || panel.header_divider != contract.header_divider
                    || panel.icon != contract.icon
                {
                    return Err(format!(
                        "pure-Rust plugin '{}': backend panel '{}' drifts from manifest",
                        manifest.id, contract.kind
                    ));
                }
            }
        }
        ClientPluginKind::Tsx => {
            return Err(format!(
                "pure-TSX plugin '{}': must not have a Rust backend",
                manifest.id
            ));
        }
    }
    Ok(())
}

/// Validates installed Surface `PanelDescriptor`/`DrawerSpec` values against a manifest.
fn validate_surface_against_manifest(
    manifest: &ClientPluginManifest,
    surface: &PluginRegistry,
) -> Result<(), String> {
    for contract in manifest.panels {
        let descriptor = surface
            .descriptor(contract.surface_kind)
            .ok_or_else(|| {
                format!(
                    "plugin '{}': missing Surface provider for panel '{}'",
                    manifest.id, contract.surface_kind
                )
            })?;
        if descriptor.slot != contract.slot {
            return Err(format!(
                "plugin '{}': panel '{}' slot {:?} != manifest {:?}",
                manifest.id, contract.surface_kind, descriptor.slot, contract.slot
            ));
        }
        if descriptor.mount_mode != contract.mount_mode {
            return Err(format!(
                "plugin '{}': panel '{}' mount_mode {:?} != manifest {:?}",
                manifest.id, contract.surface_kind, descriptor.mount_mode, contract.mount_mode
            ));
        }
        if descriptor.persisted != contract.persisted {
            return Err(format!(
                "plugin '{}': panel '{}' persisted {} != manifest {}",
                manifest.id, contract.surface_kind, descriptor.persisted, contract.persisted
            ));
        }
        if descriptor.requires_backend != contract.requires_backend {
            return Err(format!(
                "plugin '{}': panel '{}' requires_backend {} != manifest {}",
                manifest.id,
                contract.surface_kind,
                descriptor.requires_backend,
                contract.requires_backend
            ));
        }
        if descriptor.occludes_native != contract.occludes_native {
            return Err(format!(
                "plugin '{}': panel '{}' occludes_native {} != manifest {}",
                manifest.id,
                contract.surface_kind,
                descriptor.occludes_native,
                contract.occludes_native
            ));
        }
        if descriptor.primary_candidate != contract.primary_candidate {
            return Err(format!(
                "plugin '{}': panel '{}' primary_candidate {} != manifest {}",
                manifest.id,
                contract.surface_kind,
                descriptor.primary_candidate,
                contract.primary_candidate
            ));
        }
        if descriptor.listed_in_sidebar != contract.listed_in_sidebar {
            return Err(format!(
                "plugin '{}': panel '{}' listed_in_sidebar {} != manifest {}",
                manifest.id,
                contract.surface_kind,
                descriptor.listed_in_sidebar,
                contract.listed_in_sidebar
            ));
        }
        if descriptor.close_order_weight != contract.close_order_weight {
            return Err(format!(
                "plugin '{}': panel '{}' close_order_weight {} != manifest {}",
                manifest.id,
                contract.surface_kind,
                descriptor.close_order_weight,
                contract.close_order_weight
            ));
        }
        if descriptor.min_size.min_width != contract.min_width
            || descriptor.min_size.min_height != contract.min_height
        {
            return Err(format!(
                "plugin '{}': panel '{}' min_size ({}, {}) != manifest ({}, {})",
                manifest.id,
                contract.surface_kind,
                descriptor.min_size.min_width,
                descriptor.min_size.min_height,
                contract.min_width,
                contract.min_height
            ));
        }
        if descriptor.icon != Some(contract.icon) {
            return Err(format!(
                "plugin '{}': panel '{}' icon {:?} != manifest {:?}",
                manifest.id, contract.surface_kind, descriptor.icon, contract.icon
            ));
        }
    }

    let width_ctx = DrawerWidthContext::new(1280.0, false, |_| false);
    for contract in manifest.drawers {
        let descriptor = surface
            .descriptor(contract.surface_kind)
            .ok_or_else(|| {
                format!(
                    "plugin '{}': missing Surface provider for drawer '{}'",
                    manifest.id, contract.surface_kind
                )
            })?;
        if descriptor.slot != SurfaceSlot::RightDrawer {
            return Err(format!(
                "plugin '{}': drawer '{}' slot {:?} != RightDrawer",
                manifest.id, contract.surface_kind, descriptor.slot
            ));
        }
        let spec = descriptor.drawer.as_ref().ok_or_else(|| {
            format!(
                "plugin '{}': drawer '{}' missing DrawerSpec",
                manifest.id, contract.surface_kind
            )
        })?;
        if spec.order != contract.order {
            return Err(format!(
                "plugin '{}': drawer '{}' order {} != manifest {}",
                manifest.id, contract.surface_kind, spec.order, contract.order
            ));
        }
        if spec.icon != contract.icon {
            return Err(format!(
                "plugin '{}': drawer '{}' icon '{}' != manifest '{}'",
                manifest.id, contract.surface_kind, spec.icon, contract.icon
            ));
        }
        let width = spec.width(&width_ctx);
        if width.default_width != contract.default_width
            || width.min_width != contract.min_width
            || width.max_width != contract.max_width
        {
            return Err(format!(
                "plugin '{}': drawer '{}' width ({}, {}, {}) != manifest ({}, {}, {})",
                manifest.id,
                contract.surface_kind,
                width.default_width,
                width.min_width,
                width.max_width,
                contract.default_width,
                contract.min_width,
                contract.max_width
            ));
        }
    }
    Ok(())
}

fn install_and_validate_backend(
    entry: &ClientPluginEntry,
    registry: &mut RustPluginRegistry,
) {
    let Some(factory) = entry.backend else {
        return;
    };
    let plugin = factory();
    let descriptor = RustBackendDescriptor {
        id: plugin.id().to_owned(),
        name: plugin.name(),
        pure_rust: plugin.pure_rust(),
        capabilities: plugin.capabilities(),
        panels: plugin.panels(),
        commands: plugin.commands(),
    };
    validate_backend_against_manifest(entry.manifest, &descriptor)
        .unwrap_or_else(|err| panic!("built-in client plugin backend contract error: {err}"));
    registry.install(plugin);
}

/// Installs all built-in Rust backends, Surface providers, and workers from the
/// single generated `CLIENT_PLUGINS` table.
pub(crate) fn install_builtin_client_plugins(ctx: &mut ClientPluginInstall<'_>) {
    for entry in generated::CLIENT_PLUGINS {
        install_and_validate_backend(entry, ctx.backends);
        if let Some(install) = entry.surface_install {
            install(ctx).unwrap_or_else(|err| {
                panic!(
                    "built-in client plugin '{}' Surface install failed: {err:?}",
                    entry.manifest.id
                )
            });
            validate_surface_against_manifest(entry.manifest, ctx.surface).unwrap_or_else(|err| {
                panic!("built-in client plugin Surface contract error: {err}")
            });
        }
    }
}

/// Installs only the Rust backend table for headless tests and bridge fallback.
pub(crate) fn install_builtin_backends(registry: &mut RustPluginRegistry) {
    for entry in generated::CLIENT_PLUGINS {
        install_and_validate_backend(entry, registry);
    }
}

#[cfg(test)]
mod tests;
