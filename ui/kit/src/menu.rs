//! Unified menu items, separators, tooltips, popup sizing, and overlay cards.

use crate::{
    occlusion::TooltipContent,
    style::{self, ColorRole, ModernStyled, dimension, shape, space, state, typography, weight},
    viewport,
};
use nsh_base::{MenuItemElement, menu_item as raw_menu_item, menu_separator as raw_menu_separator};
use nsh_core::prelude::*;

fn menu_item_shell() -> MenuItemElement {
    raw_menu_item()
        .flex_row_reverse()
        .items_center()
        .flex_none()
        .w_full()
        .min_w(px(0.0))
        .gap(px(dimension::PICKER_OPTION_GAP))
        .px(px(dimension::PICKER_OPTION_INSET_X))
        .py(px(dimension::PICKER_OPTION_INSET_Y))
        .rounded(px(shape::PICKER_OPTION))
        .modern_type(typography::PICKER_OPTION)
        .text_color(style::color(ColorRole::Body))
        .outline(px(0.0))
        .indicator_style(|s| {
            s.flex_none()
                .w(px(dimension::PICKER_OPTION_MARK))
                .h(px(dimension::PICKER_OPTION_MARK))
        })
        .hover(|s| s.bg(style::color(ColorRole::Hover)))
        .active(|s| s.bg(style::color(ColorRole::Raised)))
        .focus(|s| {
            s.bg(style::color(ColorRole::Raised))
                .text_color(style::color(ColorRole::Text))
        })
        .checked_style(|s| {
            s.bg(style::color(ColorRole::Hover))
                .text_color(style::color(ColorRole::Text))
                .font_weight(weight::STRONG)
        })
        .disabled_style(|s| {
            s.opacity(state::DISABLED_OPACITY)
                .bg(AdaptiveColor::TRANSPARENT)
                .outline(px(0.0))
        })
}

fn menu_item_leading_content(leading: Option<AnyElement>, label_el: impl IntoElement) -> View {
    let mut content = view()
        .flex_row()
        .items_center()
        .flex_1()
        .min_w(px(0.0))
        .gap(px(dimension::PICKER_OPTION_GAP));
    if let Some(leading) = leading {
        content = content.child(leading);
    }
    content.child(label_el)
}

fn menu_item_content(icon_name: Option<&str>, label_el: impl IntoElement) -> View {
    let leading = icon_name.map(|icon_name| {
        style::icon(icon_name)
            .w(px(dimension::MENU_ICON))
            .h(px(dimension::MENU_ICON))
            .text_color(style::color(ColorRole::Muted))
            .accessibility_elements_hidden(true)
            .into_element()
    });
    menu_item_leading_content(leading, label_el)
}

/// Reactive menu item whose leading artwork follows the same state as its label.
pub fn reactive_menu_item_with_leading(
    leading: impl Fn() -> AnyElement + 'static,
    label: impl Fn() -> String + Copy + 'static,
) -> MenuItemElement {
    menu_item_shell()
        .accessibility_label(move || Some(label().into()))
        .child(menu_item_leading_content(
            Some(dynamic(leading)),
            text(label).flex_1().min_w(px(0.0)).truncate(),
        ))
}

/// Menu item accepting arbitrary leading artwork/icon element while preserving uniform check alignment.
pub fn menu_item_with_leading(
    leading: impl IntoElement,
    label: impl Into<SharedString>,
) -> MenuItemElement {
    let label = label.into();
    menu_item_shell()
        .accessibility_label(label.clone())
        .indicator(
            style::icon("check")
                .w(px(dimension::MENU_ICON))
                .h(px(dimension::MENU_ICON))
                .text_color(style::color(ColorRole::Accent))
                .opacity(0.0)
                .accessibility_elements_hidden(true),
        )
        .child(menu_item_leading_content(
            Some(leading.into_element()),
            text(label).flex_1().min_w(px(0.0)).truncate(),
        ))
}

/// Standard menu item with optional leading icon, label, and optional trailing checkmark.
/// Preserves the native MenuItemElement as the single press/focus/accessibility host.
pub fn menu_item(
    icon_name: Option<&str>,
    label: impl Into<SharedString>,
    checked: Option<bool>,
) -> MenuItemElement {
    let label = label.into();
    let item = menu_item_shell().accessibility_label(label.clone());
    let item = match checked {
        Some(selected) => item
            .role(Some(AccessibilityRole::MenuItemRadio))
            .checked(Some(selected))
            .indicator(
                style::icon("check")
                    .w(px(dimension::MENU_ICON))
                    .h(px(dimension::MENU_ICON))
                    .text_color(style::color(ColorRole::Accent))
                    .opacity(if selected { 1.0 } else { 0.0 })
                    .accessibility_elements_hidden(true),
            ),
        None => item,
    };
    item.child(menu_item_content(
        icon_name,
        text(label).flex_1().min_w(px(0.0)).truncate(),
    ))
}

/// Menu item with a reactive label closure (supports live locale changes).
pub fn reactive_menu_item(
    icon_name: Option<&str>,
    label: impl Fn() -> String + Copy + 'static,
) -> MenuItemElement {
    menu_item_shell()
        .accessibility_label(move || Some(label().into()))
        .child(menu_item_content(
            icon_name,
            text(label).flex_1().min_w(px(0.0)).truncate(),
        ))
}

/// Radio menu item with reactive label and reactive checked indicator.
pub fn reactive_menu_radio_item(
    icon_name: Option<&str>,
    label: impl Fn() -> String + Copy + 'static,
    checked: impl Fn() -> bool + Copy + 'static,
) -> MenuItemElement {
    menu_item_shell()
        .role(Some(AccessibilityRole::MenuItemRadio))
        .checked(move || Some(checked()))
        .accessibility_label(move || Some(label().into()))
        .indicator(
            style::icon("check")
                .w(px(dimension::MENU_ICON))
                .h(px(dimension::MENU_ICON))
                .text_color(style::color(ColorRole::Accent))
                .opacity(move || if checked() { 1.0_f32 } else { 0.0_f32 })
                .accessibility_elements_hidden(true),
        )
        .child(menu_item_content(
            icon_name,
            text(label).flex_1().min_w(px(0.0)).truncate(),
        ))
}

/// Hairline menu separator shared across context menus and popups.
pub fn menu_separator() -> impl IntoElement {
    raw_menu_separator()
        .h(px(dimension::BORDER))
        .my(px(space::XS))
        .mx(px(space::XXS))
        .bg(style::color(ColorRole::SoftBorder))
}

/// Consistent secondary-typography tooltip content wrapper.
pub fn tooltip(label: impl Fn() -> String + 'static) -> TooltipContent {
    TooltipContent(text(label).modern_secondary().into_element())
}

/// Non-shrinking menu inventory wrapper that records natural height for popup sizing.
pub fn fit_menu_body(content_height: Signal<Option<f32>>) -> View {
    view()
        .flex_col()
        .flex_none()
        .overflow_hidden()
        .on_layout(move |bounds: &Bounds<Points>| {
            content_height.set(Some(bounds.size.height.0));
        })
}

/// The room the reported viewport leaves for a popup on one axis.
///
/// See [`viewport::room`]: a host that draws the app in a window of its own
/// reports that window instead, so a report that cannot hold a menu must not
/// shrink one.
fn popup_room(axis: f32, floor: f32) -> Option<f32> {
    viewport::room(axis, dimension::COMPOSER_POPUP_VIEWPORT_INSET, floor)
}

/// `limit`, unless the viewport is narrower and still wide enough for a menu.
fn popup_width(limit: f32) -> f32 {
    popup_room(window().width.0, dimension::MENU_MIN_WIDTH).map_or(limit, |room| limit.min(room))
}

/// Unified menu surface clamped to the active window viewport.
pub fn fit_menu_popup_style(
    style: nsh_core::element::StyleRefinement,
    content_height: Signal<Option<f32>>,
    min_width: f32,
    max_width: f32,
) -> nsh_core::element::StyleRefinement {
    let chrome = 2.0 * (dimension::COMPOSER_POPUP_INSET + dimension::BORDER);
    style
        .modern_menu_card()
        .min_w(move || px(popup_width(min_width)))
        .max_w(move || px(popup_width(max_width)))
        .min_h(move || {
            px(content_height.get().map_or(0.0, |height| {
                let natural = height + chrome;
                popup_room(window().height.0, dimension::VIEWPORT_BOUNDING_FLOOR)
                    .map_or(natural, |room| natural.min(room))
            }))
        })
}

/// Elevated overlay card used by completion popups and floating previews.
pub fn overlay_card() -> View {
    view()
        .min_w(px(0.0))
        .bg(style::color(ColorRole::Overlay))
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::Border))
        .rounded(px(shape::COMPLETION))
        .shadow(style::popover_shadows())
        .style_when(dark, |s| s.shadow(style::popover_shadows_for(true)))
}
