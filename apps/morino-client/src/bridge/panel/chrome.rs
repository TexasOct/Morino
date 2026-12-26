//! Per-panel and add-menu chrome components mounted inside the TSX shell.

use std::rc::Rc;

use morino_ui_kit::{
    design::dimension::{TAB_STATUS_DOT, TAB_STATUS_GAP},
    style::{self, ColorRole, space},
};
use morino_ui_surface::plugin::{PanelInstance, TabInlineEditor};
use nsh_core::prelude::*;

use crate::core::client::ClientCore;

/// Props shared by native chrome pieces addressed by a projected panel id.
#[derive(Clone, Copy, PartialEq, Props)]
pub struct CorePanelChromeProps {
    /// Projected surface panel id.
    pub panel_id: Prop<SharedString>,
}

fn with_panel_instance<R>(panel_id: &str, f: impl FnOnce(&dyn PanelInstance) -> R) -> Option<R> {
    let core = ClientCore::current()?;
    let resource = core.surface.resolve_panel(panel_id)?;
    let frame = core.surface.frame.borrow();
    let entry = frame.state().instance_for_resource(&resource)?;
    Some(f(entry.instance.as_ref()))
}

fn panel_leading_badges(panel_id: &str) -> AnyElement {
    let Some((status, renders_status, presentation)) = with_panel_instance(panel_id, |instance| {
        (
            instance.tab_status(),
            instance.tab_renders_status(),
            instance.tab_presentation(),
        )
    }) else {
        return view().into_element();
    };
    let (decoration, dirty) = presentation
        .map(|presentation| (Some(presentation.decoration), Some(presentation.dirty)))
        .unwrap_or((None, None));
    let mut badges = view()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(space::XS));
    match (status, decoration) {
        (Some(status), Some(decoration)) if !renders_status => {
            badges = badges.child(
                view()
                    .flex_row()
                    .flex_none()
                    .items_center()
                    .child(style::animated_status_light(
                        status,
                        style::dimension::STATUS_DOT,
                        TAB_STATUS_GAP,
                    ))
                    .child(dynamic(move || decoration())),
            );
        }
        (Some(_), Some(decoration)) | (None, Some(decoration)) => {
            badges = badges.child(dynamic(move || decoration()));
        }
        (Some(status), None) => {
            badges = badges.child(style::animated_status_light(
                status,
                style::dimension::STATUS_DOT,
                0.0,
            ));
        }
        (None, None) => {}
    }
    if let Some(dirty) = dirty {
        badges = badges.child(when(
            move || dirty.get(),
            || {
                view()
                    .flex_none()
                    .w(px(TAB_STATUS_DOT))
                    .h(px(TAB_STATUS_DOT))
                    .rounded_full()
                    .bg(style::color(ColorRole::Quiet))
                    .accessibility_elements_hidden(true)
            },
        ));
    }
    badges.into_element()
}

/// Leading tab/pane-header badges owned by the Rust panel instance:
/// status light, provider decoration and dirty mark in the original order.
#[component]
pub fn CorePanelLeading(props: CorePanelChromeProps) -> impl IntoElement {
    view()
        .flex_none()
        .child(dynamic(move || panel_leading_badges(&props.panel_id.get())))
}

/// Props addressing one registered `+` add-menu entry rendered natively.
#[derive(Clone, Copy, PartialEq, Props)]
pub struct CoreAddMenuIconProps {
    /// Registered Rust provider kind.
    pub panel_kind: Prop<SharedString>,
    /// Add-menu entry identifier inside that provider.
    pub entry_id: Prop<SharedString>,
}

fn add_menu_entry_icon(panel_kind: &str, entry_id: &str) -> AnyElement {
    let icon_element = ClientCore::current().and_then(|core| {
        let frame = core.surface.frame.borrow();
        let state = frame.state();
        let entry = state
            .add_menu_entries()
            .into_iter()
            .find(|(kind, entry)| *kind == panel_kind && entry.id == entry_id)
            .map(|(_, entry)| entry)?;
        match entry.icon {
            morino_ui_surface::plugin::AddMenuIcon::Element(el) => Some(
                view()
                    .flex_none()
                    .w(px(style::dimension::ICON))
                    .h(px(style::dimension::ICON))
                    .items_center()
                    .justify_center()
                    .text_color(style::color(ColorRole::Text))
                    .child(*el)
                    .into_element(),
            ),
            morino_ui_surface::plugin::AddMenuIcon::Named(name) => Some(
                style::icon(name)
                    .size(px(style::dimension::ICON))
                    .flex_none()
                    .text_color(style::color(ColorRole::Muted))
                    .into_element(),
            ),
        }
    });
    icon_element.unwrap_or_else(|| {
        style::icon("bot")
            .size(px(style::dimension::ICON))
            .flex_none()
            .text_color(style::color(ColorRole::Muted))
            .into_element()
    })
}

/// Renders one Rust-owned `+` add-menu entry icon directly (preserving authored
/// brand colors for `AddMenuIcon::Element` marks and inheriting foreground for
/// monochrome SVGs).
#[component]
pub fn CoreAddMenuIcon(props: CoreAddMenuIconProps) -> impl IntoElement {
    view()
        .flex_none()
        .items_center()
        .justify_center()
        .child(dynamic(move || {
            add_menu_entry_icon(&props.panel_kind.get(), &props.entry_id.get())
        }))
}

fn panel_sidebar_leading(panel_id: &str) -> AnyElement {
    let Some((custom, fallback)) = with_panel_instance(panel_id, |instance| {
        if let Some(render) = instance.tab_sidebar_decoration() {
            (Some(render), None)
        } else {
            (
                None,
                instance
                    .tab_presentation()
                    .map(|presentation| presentation.decoration),
            )
        }
    }) else {
        return view().into_element();
    };
    if let Some(render) = custom {
        return dynamic(move || render()).into_element();
    }
    if let Some(render) = fallback {
        return view()
            .flex_none()
            .w(px(style::dimension::ICON))
            .h(px(style::dimension::ICON))
            .items_center()
            .justify_center()
            .child(dynamic(move || render()))
            .into_element();
    }
    view().into_element()
}

/// Leading decoration for a sidebar row, honoring the provider's sidebar
/// decoration and falling back to the tab decoration.
#[component]
pub fn CorePanelSidebarLeading(props: CorePanelChromeProps) -> impl IntoElement {
    view().flex_none().child(dynamic(move || {
        panel_sidebar_leading(&props.panel_id.get())
    }))
}

fn panel_sidebar_status(panel_id: &str) -> AnyElement {
    let Some((trailing, status, renders_status)) = with_panel_instance(panel_id, |instance| {
        (
            instance.tab_sidebar_status(),
            instance.tab_status(),
            instance.tab_renders_status(),
        )
    }) else {
        return view().into_element();
    };
    if let Some(render) = trailing {
        return view()
            .flex_none()
            .w(px(style::dimension::ICON))
            .h(px(style::dimension::ICON))
            .items_center()
            .justify_center()
            .child(dynamic(move || render()))
            .into_element();
    }
    if !renders_status && let Some(status) = status {
        return style::animated_status_light(
            status,
            style::dimension::SIDEBAR_STATUS_SLOT,
            space::XS,
        )
        .into_element();
    }
    view().into_element()
}

/// Leading status indicator for a sidebar row.
#[component]
pub fn CorePanelSidebarStatus(props: CorePanelChromeProps) -> impl IntoElement {
    view()
        .flex_none()
        .child(dynamic(move || panel_sidebar_status(&props.panel_id.get())))
}

/// Provider-owned pane-header badge (for example VCS branch or worktree).
#[component]
pub fn CorePanelHeaderBadge(props: CorePanelChromeProps) -> impl IntoElement {
    view().flex_none().child(dynamic(move || {
        with_panel_instance(&props.panel_id.get(), |instance| instance.header_badge())
            .flatten()
            .unwrap_or_else(|| view().into_element())
    }))
}

/// Provider-owned interactive chrome placed after the pane identity.
#[component]
pub fn CorePanelHeaderLeading(props: CorePanelChromeProps) -> impl IntoElement {
    view().flex_none().child(dynamic(move || {
        with_panel_instance(&props.panel_id.get(), |instance| instance.header_leading())
            .flatten()
            .unwrap_or_else(|| view().into_element())
    }))
}

/// Provider-owned inline tab editor (for example session/file rename).
#[component]
pub fn CorePanelInlineEditor(props: CorePanelChromeProps) -> impl IntoElement {
    let Some(editor) =
        with_panel_instance(&props.panel_id.get(), PanelInstance::tab_inline_editor).flatten()
    else {
        return view().into_element();
    };
    let TabInlineEditor { active, mount } = editor;
    when(
        move || active.get().is_some(),
        move || {
            let mount = Rc::clone(&mount);
            dynamic(move || mount())
        },
    )
    .into_element()
}
