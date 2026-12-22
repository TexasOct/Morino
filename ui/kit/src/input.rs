//! Unified text input, search field, form field, and select trigger primitives.

use crate::style::{self, ColorRole, ModernStyled, dimension, motion, shape, space, typography};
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
        .adaptive_rounded(shape::CONTROL, shape::MOBILE_INPUT)
        .style_when(style::is_touch_layout, |s| {
            s.min_h(|| px(style::mobile_touch_target()))
                .px(px(space::MD + 2.0))
                .modern_type(typography::MOBILE_UI)
        })
        .modern_type(typography::UI)
        .text_color(style::color(ColorRole::Text))
        .placeholder_color(placeholder_quiet)
        .bg(style::color(ColorRole::Inset))
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::InputBorder))
        .hover(|s| s.border_color(style::color(ColorRole::Muted)))
        .focus(|s| s.border_color(style::color(ColorRole::Accent)))
        .style_when(
            || !reduce_motion(),
            |s| {
                s.transition_colors()
                    .duration(motion::FEEDBACK_MS)
                    .ease_out()
            },
        )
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
        .style_when(style::is_touch_layout, |s| {
            s.modern_type(typography::MOBILE_UI)
        })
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
        .bg(style::wash_surface())
        .border_color(style::line_border())
        .focus_within(|s| s.border_color(style::color(ColorRole::Focus)))
        .style_when(
            || !reduce_motion(),
            |s| {
                s.transition_colors()
                    .duration(motion::FEEDBACK_MS)
                    .ease_out()
            },
        );
    let frame = if let Some(focused) = focused {
        frame.style_when(focused, |s| s.border_color(style::color(ColorRole::Focus)))
    } else {
        frame
    };
    frame
        .child(
            style::adaptive_icon("search", dimension::ICON, dimension::MOBILE_ICON_MD)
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
    style::press_feedback(
        view()
            .flex_row()
            .items_center()
            .gap(px(space::SM))
            .w_full()
            .modern_value_field()
            .bg(style::wash_surface())
            .border_color(style::line_border())
            .hover(|s| s.bg(style::tile_surface()))
            .active(|s| s.bg(style::color(ColorRole::Inset)))
            .style_when(expanded, |s| {
                s.bg(style::selection_surface())
                    .border_color(style::selection_border())
            })
            .child(
                style::adaptive_icon(icon_name, dimension::ICON, dimension::MOBILE_ICON_MD)
                    .text_color(style::color(ColorRole::Quiet))
                    .accessibility_elements_hidden(true),
            )
            .child(text(label).min_w(px(0.0)).flex_1().truncate())
            .child(
                style::adaptive_icon("chevron-down", dimension::ICON, dimension::MOBILE_ICON_SM)
                    .rotate(move || deg(if expanded() { 180.0 } else { 0.0 }))
                    .style_when(
                        || !reduce_motion(),
                        |s| {
                            s.transition_transform()
                                .duration(motion::FEEDBACK_MS)
                                .ease_out()
                        },
                    )
                    .accessibility_elements_hidden(true),
            ),
        motion::ROW_PRESS_SCALE,
    )
}
