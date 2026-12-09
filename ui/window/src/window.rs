//! Visibility and sizing for retained window pages, and window-scoped
//! orchestration contracts.
use nsh_core::prelude::*;
use octarium_ui_theme::style;

/// Window plugin contracts, re-exported so a window does not depend on the
/// plugin crate directly.
pub use octarium_ui_plugin::api::workspace_window::{
    FramePhase, FrameServices, HostFacts, WindowFacts,
};
/// The window's event bus, re-exported so a shell does not depend on the plugin
/// contract directly.
pub use octarium_ui_plugin::bus::EventBus;

pub mod close;
pub mod drag;
pub mod kinds;
pub mod layout;
pub mod reconcile;
pub mod rename;
pub mod resize;
pub mod resource;
pub mod tab;
pub mod workspace;

/// In-window backdrop for a retained overlay; its owner handles focus and dismissal.
pub fn overlay_scrim(
    label: impl Fn() -> String + 'static,
    dismiss: impl Fn() + 'static,
) -> nsh_base::ButtonElement {
    nsh_base::button()
        .absolute()
        .inset_0()
        .bg(style::modal_scrim())
        .accessibility_label(move || Some(label().into()))
        .on_press(dismiss)
}

/// Restyle an in-window retained panel as a bottom sheet without moving its children.
/// The caller owns the overlay layer and dismissal policy.
pub fn bottom_sheet(
    panel: nsh_core::element::StyleRefinement,
) -> nsh_core::element::StyleRefinement {
    use octarium_ui_theme::style::{SurfaceRole, dimension, shape};

    panel
        .rounded_t(px(shape::SHEET))
        .border_t(px(dimension::BORDER))
        .border_color(style::surface_edge(SurfaceRole::Popover))
        .bg(style::surface_fill(SurfaceRole::Popover))
        .shadow_md()
}

/// Hide the frame while keeping its children mounted.
pub fn retained_page(hidden: impl Fn() -> bool + 'static) -> View {
    view()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .style_when(hidden, |style| style.hidden())
}
