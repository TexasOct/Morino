//! Rust-to-TSX bridge modules exported under `morino-client/native`.
//!
//! Host shell services (`MorinoRuntime`, `MorinoPreferences`, `MorinoI18n`,
//! `MorinoOcclusion`, `MorinoPlugins`) live here, while every feature plugin
//! crate registers its own typed backend module uniformly through
//! [`plugins::register_native_modules`].

use nsh_core::element::Registry;

mod core;
mod desktop;
mod hosts;
mod layout;
mod notifications;
mod panel;
mod preferences;
mod runtime;
mod storage;
mod surface;

pub(crate) use core::enqueue_host_action;
pub(crate) use hosts::notify_host_agents_revision;
pub(crate) use notifications::publish_activation as publish_notification_activation;
pub(crate) mod i18n;
pub(crate) mod occlusion;
pub(crate) mod plugins;
pub(crate) mod updates;

pub(crate) fn register(registry: &mut Registry) {
    registry
        .register::<panel::CorePanelHost>()
        .register::<panel::CorePanelLeading>()
        .register::<panel::CoreAddMenuIcon>()
        .register::<panel::CorePanelSidebarLeading>()
        .register::<panel::CorePanelSidebarStatus>()
        .register::<panel::CorePanelHeaderBadge>()
        .register::<panel::CorePanelHeaderLeading>()
        .register::<panel::CorePanelInlineEditor>()
        .register::<panel::CoreSidebarSections>()
        .register::<panel::CorePrimaryEmpty>()
        .register::<panel::CoreMainPageNavigation>()
        .register::<surface::CoreSurfacePump>()
        .register::<panel::CoreSurfaceMaterial>()
        .register::<panel::CoreShellOverlays>()
        .module::<core::MorinoCore>()
        .module::<surface::MorinoSurface>()
        .module::<runtime::MorinoRuntime>()
        .module::<hosts::MorinoHosts>()
        .module::<desktop::MorinoHost>()
        .module::<notifications::MorinoNotifications>()
        .module::<preferences::MorinoPreferences>()
        .module::<i18n::MorinoI18n>()
        .module::<occlusion::MorinoOcclusion>()
        .module::<plugins::MorinoPlugins>()
        .module::<layout::MorinoLayout>()
        .module::<storage::MorinoStorage>()
        .module::<updates::MorinoUpdates>();
    plugins::register_native_modules(registry);
}
