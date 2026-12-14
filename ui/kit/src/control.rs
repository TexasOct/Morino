//! Unified switch, slider, and segmented control track primitives.

use crate::style::{self, ColorRole, dimension, shape, space, state};
use nsh_base::{SliderElement, SwitchElement, slider as raw_slider, switch as raw_switch};
use nsh_core::prelude::*;

/// Styled switch with reverse label-first row layout, pill track, and thumb.
pub fn switch(
    checked: impl Fn() -> bool + Copy + 'static,
    disabled: impl Fn() -> bool + 'static,
    label: impl Fn() -> String + 'static,
    on_change: impl Fn(bool) + 'static,
) -> SwitchElement {
    raw_switch()
        .checked(checked)
        .disabled(disabled)
        .accessibility_label(move || Some(label().into()))
        .flex_row_reverse()
        .w_full()
        .justify_between()
        .items_center()
        .gap(px(space::MD))
        .py(px(space::XS))
        .rounded(px(shape::CONTROL))
        .border(px(dimension::BORDER))
        .border_color(AdaptiveColor::TRANSPARENT)
        .disabled_style(|s| s.opacity(state::DISABLED_OPACITY))
        .track_class("w-9 h-5 rounded-full p-0.5")
        .track_style(move |s| {
            s.bg(style::color(if checked() {
                ColorRole::Accent
            } else {
                ColorRole::Border
            }))
        })
        .thumb_class("w-4 h-4 rounded-full checked:translate-x-4")
        .thumb_style(|s| s.bg(style::color(ColorRole::Pane)))
        .on_change(move |next: &bool| on_change(*next))
}

/// Styled horizontal slider track, active range, and circular thumb.
pub fn slider_bar() -> SliderElement {
    raw_slider()
        .flex_1()
        .min_w(px(0.0))
        .disabled_style(|s| s.opacity(1.0_f32))
        .track_class("h-8 justify-center mx-2")
        .indicator_class("h-1 rounded-full")
        .indicator_style(|s| s.bg(style::color(ColorRole::Border)))
        .range_class("rounded-full")
        .range_style(|s| s.bg(style::color(ColorRole::Accent)))
        .thumb_class("size-4 rounded-full border focus-visible:border-2")
        .thumb_style(|s| {
            s.bg(style::color(ColorRole::Pane))
                .border_color(style::color(ColorRole::Accent))
        })
}

/// Unified recessed track container for segmented options.
pub fn segmented_track() -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(dimension::SEGMENTED_GROUP_GAP))
        .p(px(space::XXS))
        .rounded(px(shape::CONTROL + space::XXS))
        .bg(style::color(ColorRole::Inset))
        .border(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
}
