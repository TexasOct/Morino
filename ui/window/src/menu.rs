//! App-rendered, anchored panel menus. NSH owns dismissal and keyboard
//! navigation; fixed command inventories expand fully without a scroll range.
use std::rc::Rc;

use nsh_core::{overlay::Align, prelude::*};
use octarium_ui_component::menu as shared;
use octarium_ui_theme::style::{self, ColorRole, dimension, space};

pub use shared::{fit_menu_body, fit_menu_popup_style, menu_separator as separator};

// `tests` is a public seam: octarium-client's lib tests drive this menu
// through MenuHarness, so the module must exist in normal builds too.
pub mod tests;

pub fn panel_menu(
    icon: &'static str,
    label: impl Fn() -> String + 'static,
    blocked: impl Fn() -> bool + 'static,
    unavailable: impl Fn() -> bool + 'static,
    selected: impl Fn() -> bool + 'static,
    items: impl Fn() -> Vec<AnyElement> + 'static,
) -> impl IntoElement {
    panel_menu_for_popup(
        icon,
        label,
        blocked,
        unavailable,
        selected,
        items,
        octarium_ui_theme::occlusion::Popup::new(),
    )
}

pub fn panel_menu_for_popup(
    icon: &'static str,
    label: impl Fn() -> String + 'static,
    blocked: impl Fn() -> bool + 'static,
    unavailable: impl Fn() -> bool + 'static,
    selected: impl Fn() -> bool + 'static,
    items: impl Fn() -> Vec<AnyElement> + 'static,
    popup: octarium_ui_theme::occlusion::Popup,
) -> impl IntoElement {
    let unavailable = computed(unavailable);
    let open = signal(false);
    let content_height = signal(None::<f32>);
    let opening = signal(0_u64);
    let blocked = Rc::new(blocked);
    let opening_blocked = blocked.clone();
    let trigger_blocked = blocked.clone();
    // A composition starting while a menu is open must also revoke the menu.
    effect(move || {
        if (unavailable.get() || blocked()) && open.get() {
            open.set(false);
        }
    });
    popup
        .menu()
        .open(move || Some(open.get()))
        .on_open_change(move |event: &nsh_base::MenuEvent| {
            if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                let next = *next && !unavailable.get_untracked() && !opening_blocked();
                if next && !open.get_untracked() {
                    opening.update(|n| *n = n.wrapping_add(1));
                }
                popup.open_change(next);
                open.set(next);
            }
        })
        .align(Align::End)
        .offset(Points(space::XS))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_style(move |s| {
            fit_menu_popup_style(
                s,
                content_height,
                dimension::COMPOSER_POPUP_MAX,
                dimension::COMPOSER_POPUP_MAX,
            )
            // Fixed panel commands must all fit at once, overriding Menu's
            // available-space cap in a short window.
            .min_h(move || {
                px(content_height.get().unwrap_or_default()
                    + 2.0 * (dimension::COMPOSER_POPUP_INSET + dimension::BORDER))
            })
        })
        .trigger(
            style::disclosure_action(icon)
                .label(label)
                .disabled(move || unavailable.get() || trigger_blocked())
                .disabled_style(|s| {
                    s.opacity(move || style::availability_opacity(unavailable.get(), 1.0))
                })
                .style_when(
                    move || !open.get() && selected(),
                    |s| {
                        s.bg(style::color(ColorRole::Raised))
                            .text_color(style::color(ColorRole::Text))
                    },
                )
                .style_when(
                    move || open.get(),
                    |s| {
                        s.bg(style::color(ColorRole::Inset))
                            .text_color(style::color(ColorRole::Text))
                    },
                ),
        )
        .child(each(
            move || vec![opening.get()],
            |opening| *opening,
            // The popup owns the rows through exit. A rapid reopen still
            // rebuilds them with fresh command targets.
            move |_, _| fit_menu_body(content_height).children(untracked(&items)),
        ))
}

/// Leading action icon, bounded caption and the shared trailing check slot.
/// The MenuItem remains the only press/focus/accessibility host.
pub fn action(icon: &str, label: impl Into<SharedString>) -> nsh_base::MenuItemElement {
    action_with_icon(
        style::icon(icon)
            .w(px(dimension::MENU_ICON))
            .h(px(dimension::MENU_ICON))
            .text_color(style::color(ColorRole::Quiet)),
        label,
    )
}

/// Brand artwork can occupy the same decoration slot without changing semantics.
pub fn action_with_icon(
    icon: impl IntoElement,
    label: impl Into<SharedString>,
) -> nsh_base::MenuItemElement {
    shared::menu_item_with_leading(icon, label)
}

pub fn choice(
    icon: &str,
    label: impl Into<SharedString>,
    selected: bool,
) -> nsh_base::MenuItemElement {
    shared::menu_item(Some(icon), label, Some(selected))
}
