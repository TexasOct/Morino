//! Generic host component mounting any Rust plugin provider inside the TSX shell.

use std::rc::Rc;

use morino_domain::settings::fonts::FontTarget;
use morino_ui_kit::{
    scope::{UiScope, provide_scope},
    style::{self, ModernStyled, typography},
};
use morino_ui_surface::{
    frame::{WorkspaceFrame, dialog::ConnectHostTrigger},
    plugin::{HostCommand, ResourceKey},
};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::core::enqueue_host_action;
use crate::core::client::ClientCore;
use morino_plugin_sdk::contracts::ActionKind;

mod chrome;
#[cfg(test)]
mod tests;

pub use chrome::{
    CoreAddMenuIcon, CorePanelHeaderBadge, CorePanelHeaderLeading, CorePanelInlineEditor,
    CorePanelLeading, CorePanelSidebarLeading, CorePanelSidebarStatus,
};
fn unavailable() -> AnyElement {
    view()
        .flex_1()
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .child(
            text("Plugin panel unavailable")
                .text_size(px(12.0))
                .text_color(move || theme().muted_foreground),
        )
        .into_element()
}

/// Props for a Rust-provider panel hosted by the TSX shell.
#[derive(Clone, Copy, PartialEq, Props)]
pub struct CorePanelHostProps {
    /// Registered Rust provider kind.
    pub kind: Prop<SharedString>,
    /// Provider-owned resource key, or empty for the provider's empty state.
    pub resource_key: Prop<SharedString>,
}

fn install_core_preset() {
    if let Some(core) = ClientCore::current()
        && let Some(settings) = &core.settings
    {
        morino_ui_kit::style::install_preset_with_intensity(
            settings.theme_preset(),
            settings.theme_intensity(),
        );
    }
}

fn install_surface_material() {
    let core = ClientCore::ensure_surface();
    let Some(settings) = core.settings.clone() else {
        return;
    };
    let host = crate::platform::material::current_host();
    let preferences = settings.material_preferences();
    let mode = crate::platform::material::mount(host, preferences);
    let dark = settings.is_dark();
    let intensity = computed(move || preferences.get().intensity);
    morino_ui_kit::style::install_surface_mode(mode, intensity);
    morino_ui_kit::style::install_canvas_opacity(computed(move || {
        morino_ui_kit::style::canvas_opacity(mode.get(), dark.get())
    }));
}

fn install_shell_contexts(core: &Rc<ClientCore>) {
    provide_scope(UiScope::default());
    let _ = core.ensure_occlusion();
    if let Some(settings) = &core.settings {
        style::install_preset_with_intensity(settings.theme_preset(), settings.theme_intensity());
        if use_context::<style::FontSizes>().is_none() {
            crate::core::preferences::provide(settings);
        }
    }
    if use_context::<style::MobileSurface>().is_none() {
        provide_context(style::MobileSurface(core.host_ui.compact));
    }
    // Always route SettingsFeedback through the shared HostCommand sink in the
    // TSX shell: `ClientCore::ensure_for_tsx()` passes an unmounted
    // `WindowNotifications`, so inheriting that would silently drop toasts.
    {
        let weak_frame = Rc::downgrade(&core.surface.frame);
        provide_context(morino_ui_settings::view::SettingsFeedback(Rc::new(
            move |message, level| {
                let Some(frame) = weak_frame.upgrade() else {
                    return;
                };
                let Ok(frame) = frame.try_borrow() else {
                    return;
                };
                let sink = frame.state().command_sink();
                sink(HostCommand::ShowToast {
                    message: morino_i18n::message::UiText::verbatim(message),
                    level,
                });
            },
        )));
    }
    if use_context::<ConnectHostTrigger>().is_none() {
        provide_context(ConnectHostTrigger(Rc::new(|| {
            enqueue_host_action(ActionKind::RequestManageHosts, serde_json::json!({}));
        })));
    }
    WorkspaceFrame::register_services(&core.surface.frame);
}

/// Props for the shared Rust surface-style scope around the TSX shell.
#[derive(Clone, PartialEq, Props)]
pub struct CoreSurfaceMaterialProps {
    /// The shell content inheriting the Rust style contexts.
    pub children: Children,
}

/// Installs the shared Rust material, surface, and shell contexts for Rust
/// provider views and overlays mounted inside the TSX shell.
#[component]
pub fn CoreSurfaceMaterial(props: CoreSurfaceMaterialProps) -> impl IntoElement {
    let core = ClientCore::ensure_surface();
    install_surface_material();
    install_shell_contexts(&core);
    nsh_core::prelude::spawn(async move {
        super::updates::attach_to_settings_if_ready();
    });
    let ui_family = core
        .settings
        .as_ref()
        .map(|settings| settings.font_family(FontTarget::Ui));
    view()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .selection_color(morino_ui_kit::style::text_selection_hsla)
        .modern_type(typography::UI)
        .font_family(move || {
            ui_family
                .map(|family| family.get())
                .unwrap_or_else(|| morino_ui_kit::fonts::DEFAULT_UI_FONT_STACK.to_owned())
        })
        .child(props.children)
}

fn shell_overlays_view(core: &Rc<ClientCore>) -> AnyElement {
    let (host, providers) = {
        let frame = core.surface.frame.borrow();
        let state = frame.state();
        (
            state.host_bridge(),
            state.registry().providers().cloned().collect::<Vec<_>>(),
        )
    };
    let overlays = providers
        .into_iter()
        .filter_map(|provider| provider.mount_shell_overlay(host.clone()))
        .collect::<Vec<_>>();
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::BoxNone)
        .children(overlays)
        .into_element()
}

/// Mounts shell-level overlays declared by all installed Rust plugin providers
/// (for example Files mutation dialogs, Sessions rename guard overlay, and
/// Browser links modal).
#[component]
pub fn CoreShellOverlays() -> impl IntoElement {
    ClientCore::current()
        .map(|core| {
            let _ = core.ensure_occlusion();
            shell_overlays_view(&core)
        })
        .unwrap_or_else(|| {
            view()
                .absolute()
                .inset_0()
                .pointer_events(PointerEvents::BoxNone)
                .into_element()
        })
}

fn core_panel_host_view(kind: Prop<SharedString>, resource_key: Prop<SharedString>) -> AnyElement {
    install_core_preset();
    if let Some(core) = ClientCore::current() {
        let _ = core.ensure_occlusion();
    }
    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .child(dynamic(move || {
            let kind = kind.get();
            let key_text = resource_key.get();
            let Some(core) = ClientCore::current() else {
                return unavailable();
            };
            let provider = {
                let frame = core.surface.frame.borrow();
                let Some(provider) = frame.state().registry().provider(kind.as_str()) else {
                    return unavailable();
                };
                provider.clone()
            };
            if key_text.is_empty() {
                // Mount untracked so synchronous reads inside a plugin view
                // cannot subscribe CorePanelHost's dynamic region and trigger
                // full-panel remounts.
                return untracked(|| {
                    let frame = core.surface.frame.borrow();
                    let host = frame.state().host_bridge();
                    provider.mount_empty(host, 0).unwrap_or_else(unavailable)
                });
            }
            let descriptor = provider.descriptor();
            let resource = ResourceKey::new(descriptor.kind, key_text.to_string());
            if descriptor.slot == morino_ui_surface::plugin::SurfaceSlot::RightDrawer {
                // `drawer_version` only bumps when a drawer instance is newly
                // created or removed (close/reset), never on redundant shows.
                let _ = core.host_ui.drawer_version.get();
                let missing = {
                    let frame = core.surface.frame.borrow();
                    frame.state().instance_for_resource(&resource).is_none()
                };
                if missing && let Some(drawer) = descriptor.drawer.as_ref() {
                    // Instantiate drawers on the long-lived SurfaceCore pump owner,
                    // never under CorePanelHost's disposable `dynamic` owner.
                    core.surface.enqueue_action(
                        "set_active_drawer",
                        serde_json::json!({ "drawerId": drawer.id }),
                    );
                    return view().flex_1().w_full().h_full().into_element();
                }
            }
            // Mount untracked so synchronous reads inside a plugin view
            // cannot subscribe CorePanelHost's dynamic region and trigger
            // full-panel remounts.
            untracked(|| {
                morino_ui_surface::frame::FrameState::mount_resource_in_boundary(
                    &core.surface.frame,
                    &resource,
                )
                .unwrap_or_else(unavailable)
            })
        }))
        .into_element()
}

/// Mounts the provider view using the shared client core's FrameState,
/// lifecycle, services and HostBridge.
#[component]
pub fn CorePanelHost(props: CorePanelHostProps) -> impl IntoElement {
    core_panel_host_view(props.kind, props.resource_key)
}

/// Props-free host component rendering all Rust provider sidebar sections.
#[component]
pub fn CoreSidebarSections() -> impl IntoElement {
    install_core_preset();
    let sections = ClientCore::current()
        .map(|core| {
            let _ = core.ensure_occlusion();
            WorkspaceFrame::sidebar_sections(core.surface.frame.clone())
        })
        .unwrap_or_default();
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(0.0))
        .children(sections)
}

/// Renders the primary candidate's empty draft state when the surface has no
/// panel yet (for example a fresh workspace before its first session exists).
#[component]
pub fn CorePrimaryEmpty() -> impl IntoElement {
    install_core_preset();
    let element = ClientCore::current().and_then(|core| {
        let _ = core.ensure_occlusion();
        let frame = core.surface.frame.borrow();
        frame.state().primary_empty()
    });
    element.unwrap_or_else(|| view().into_element())
}

/// Props for a Rust-provider main page navigation hosted by the TSX shell.
#[derive(Clone, Copy, PartialEq, Props)]
pub struct CoreMainPageNavigationProps {
    /// Registered Rust main page provider kind.
    pub kind: Prop<SharedString>,
}

fn main_page_navigation_on_select(core: &Rc<ClientCore>) -> Rc<dyn Fn()> {
    let compact = core.host_ui.compact;
    Rc::new(move || {
        if compact.get_untracked() {
            enqueue_host_action(
                ActionKind::SetSidebarOpen,
                serde_json::json!({ "open": false }),
            );
        }
    })
}

/// Mounts the provider navigation for a main page (for example Settings) from
/// the shared client core's FrameState.
#[component]
pub fn CoreMainPageNavigation(props: CoreMainPageNavigationProps) -> impl IntoElement {
    install_core_preset();
    let element = ClientCore::current().and_then(|core| {
        let _ = core.ensure_occlusion();
        let on_select = main_page_navigation_on_select(&core);
        let frame = core.surface.frame.borrow();
        let state = frame.state();
        let kind = props.kind.get();
        let descriptor = state.registry().descriptors().find(|descriptor| {
            descriptor.kind == kind.as_str()
                && descriptor.slot == morino_ui_surface::plugin::SurfaceSlot::MainPage
        })?;
        let resource = ResourceKey::new(descriptor.kind, "main");
        state.mount_navigation_for(&resource, on_select)
    });
    element.unwrap_or_else(|| view().into_element())
}
