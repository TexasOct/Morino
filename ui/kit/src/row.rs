//! Unified section headings, key-value rows, responsive settings rows, collapsible headers, and toolbars.

use nsh_base::ButtonElement;
use nsh_core::prelude::*;

use crate::{
    button::{ButtonSize, ButtonTone, button},
    style::{self, ColorRole, ModernStyled, dimension, motion, space, typography, weight},
};

/// Uppercase sidebar / settings navigation group heading.
pub fn section_heading(title: impl Fn() -> String + 'static) -> View {
    view()
        .flex_row()
        .items_center()
        .h(px(dimension::PANE_HEADER))
        .flex_none()
        .pl(px(dimension::SIDEBAR_HEADING_INSET_LEFT))
        .pr(px(dimension::SIDEBAR_HEADING_INSET_RIGHT))
        .child(
            text(title)
                .modern_type(typography::SIDEBAR_HEADING)
                .font_weight(weight::STRONG)
                .letter_spacing(px(typography::SIDEBAR_HEADING_TRACKING))
                .text_color(style::color(ColorRole::Quiet)),
        )
}

/// Two-column key-value metadata row (`key` muted on left, `value` right-aligned or monospace).
pub fn key_value_row(
    key: impl Fn() -> String + 'static,
    value: impl Fn() -> String + 'static,
) -> View {
    view()
        .flex_row()
        .items_baseline()
        .min_w(px(0.0))
        .gap(px(dimension::AGENT_FACT_GAP))
        .py(px(dimension::AGENT_FACT_INSET_Y))
        .modern_type(typography::AGENT_FACT)
        .style_when(style::is_touch_layout, |s| {
            s.modern_type(typography::MOBILE_META)
        })
        .child(
            text(key)
                .flex_none()
                .text_color(style::color(ColorRole::Muted)),
        )
        .child(text(value).flex_1().min_w(px(0.0)).text_right())
}

/// Collapsible section header row with leading chevron and truncated secondary label.
pub fn collapsible_header(
    open: impl Fn() -> bool + Copy + 'static,
    label: impl Fn() -> String + Copy + 'static,
    on_toggle: impl Fn() + 'static,
) -> ButtonElement {
    button(ButtonTone::Ghost, ButtonSize::Dense)
        .w_full()
        .justify_start()
        .px(px(space::XS))
        .style_when(style::is_touch_layout, |s| {
            s.min_h(|| px(style::mobile_touch_target()))
                .px(px(space::SM))
                .gap(px(space::SM))
        })
        .min_w(px(0.0))
        .accessibility_label(move || Some(label().into()))
        .on_press(on_toggle)
        .child(
            style::adaptive_icon(
                "chevron-right",
                dimension::COMPACT_ICON,
                dimension::MOBILE_ICON_XS,
            )
            .text_color(style::color(ColorRole::Quiet))
            .rotate(move || deg(if open() { 90.0 } else { 0.0 }))
            .style_when(style::animations_active, |s| {
                s.transition().duration(motion::FEEDBACK_MS).ease_out()
            })
            .accessibility_elements_hidden(true),
        )
        .child(
            text(label)
                .modern_secondary()
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_META)
                        .text_color(style::color(ColorRole::Muted))
                })
                .font_weight(weight::SELECTED_ROW)
                .flex_1()
                .truncate(),
        )
}

/// Standard pane top toolbar strip with bottom hairline separator.
pub fn pane_toolbar() -> View {
    view()
        .flex_row()
        .flex_none()
        .w_full()
        .items_center()
        .gap(px(space::XS))
}
