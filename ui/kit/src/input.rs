//! Unified text input, search field, form field, and select trigger primitives.

use crate::style::{self, ColorRole, ModernStyled, dimension, shape, space, typography};
use nsh_core::{
    element::{Hsla, Input, input},
    prelude::*,
};

/// Resolved `ColorRole::Quiet` placeholder tint matching the active light/dark appearance.
pub fn placeholder_quiet() -> Hsla {
    let paint: AdaptiveColor = style::color(ColorRole::Quiet).into();
    if dark() { paint.dark } else { paint.light }
}

/// Standard single-line text input styled with inset fill and accent focus ring.
pub fn text_field() -> Input {
    input()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(dimension::CONTROL_HEIGHT))
        .px(px(space::SM))
        .rounded(px(shape::CONTROL))
        .modern_type(typography::UI)
        .text_color(style::color(ColorRole::Text))
        .placeholder_color(placeholder_quiet)
        .bg(style::color(ColorRole::Inset))
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::InputBorder))
        .hover(|s| s.border_color(style::color(ColorRole::Muted)))
        .focus(|s| s.border_color(style::color(ColorRole::Accent)))
}

/// Yield keyboard focus away from a native AppKit editor when a standard field focuses.
pub fn yield_keyboard_on_focus(field: Input) -> Input {
    let yield_keyboard = use_context::<crate::occlusion::KeyboardYield>();
    field.on_focus(move || {
        if let Some(yield_keyboard) = &yield_keyboard {
            (yield_keyboard.0)();
        }
    })
}

/// Secondary field caption above a labeled form input.
fn field_label(label: impl Fn() -> String + 'static) -> impl IntoElement {
    text(label).modern_secondary()
}

/// Standard labeled input stack (`gap = XS`).
pub fn labeled_field(label: impl Fn() -> String + Copy + 'static, field: Input) -> View {
    view()
        .flex_col()
        .w_full()
        .gap(px(space::XS))
        .child(field_label(label))
        .child(field)
}

/// Borderless inner `Input` intended to sit inside [`search_field_frame`].
pub fn search_inner_input() -> Input {
    input()
        .flex_1()
        .min_w(px(0.0))
        .p(px(0.0))
        .modern_type(typography::SETTINGS_SEARCH)
        .text_color(style::color(ColorRole::Text))
        .placeholder_color(placeholder_quiet)
        .bg(transparent_black())
        .border(px(0.0))
}

/// Shared search field container with leading search icon and focus outline.
pub fn search_field_frame(focused: Option<impl Fn() -> bool + 'static>, child: Input) -> View {
    let frame = view()
        .flex_row()
        .items_center()
        .gap(px(space::SM))
        .modern_search_field()
        .bg(style::surface_tint())
        .border_color(style::color(ColorRole::SoftBorder))
        .focus_within(|s| s.border_color(style::selection_border()));
    let frame = if let Some(focused) = focused {
        frame.style_when(focused, |s| s.border_color(style::selection_border()))
    } else {
        frame
    };
    frame
        .child(
            style::icon("search")
                .w(px(dimension::ICON))
                .h(px(dimension::ICON))
                .text_color(style::color(ColorRole::Quiet))
                .accessibility_elements_hidden(true),
        )
        .child(child)
}

/// Shared trigger frame for dropdown selectors with leading icon, label, and chevron.
pub fn select_trigger(
    icon_name: &str,
    label: impl Fn() -> String + 'static,
    expanded: impl Fn() -> bool + Copy + 'static,
) -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(space::SM))
        .w_full()
        .modern_value_field()
        .bg(style::color(ColorRole::Pane))
        .border_color(style::color(ColorRole::SoftBorder))
        .hover(|s| s.border_color(style::color(ColorRole::Muted)))
        .active(|s| s.bg(style::color(ColorRole::Inset)))
        .style_when(expanded, |s| {
            s.bg(style::color(ColorRole::Selection))
                .border_color(style::color(ColorRole::Accent))
        })
        .child(
            style::icon(icon_name)
                .text_color(style::color(ColorRole::Quiet))
                .accessibility_elements_hidden(true),
        )
        .child(text(label).min_w(px(0.0)).flex_1().truncate())
        .child(style::icon("chevron-down").accessibility_elements_hidden(true))
}
