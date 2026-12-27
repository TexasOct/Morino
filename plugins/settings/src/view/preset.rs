//! Accent choices project the domain palette, never a second view-owned table.
use morino_domain::settings::appearance::ThemePreset;
use morino_i18n::message::MessageId;
use morino_ui_kit::style::{
    self, ColorRole, ModernStyled, space, typography::SETTINGS_TITLE, weight,
};
use nsh_core::prelude::*;

use super::panel::SettingsPanel;
use crate::style::dimension::{
    SETTINGS_CHOICES, SETTINGS_STACK_WINDOW, SETTINGS_SWATCH, SETTINGS_SWATCH_OPTION,
};

pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    if super::navigation::mobile_pruned() {
        let feedback = panel.feedback;
        let mut options = view()
            .flex_row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(4.0));
        for preset in ThemePreset::ALL {
            options = options.child(option(panel.clone(), preset));
        }
        return view()
            .flex_col()
            .w_full()
            .gap(px(space::SM))
            .py(px(space::MD))
            .child(
                view()
                    .flex_row()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(space::SM))
                    .child(
                        text(move || copy.text(MessageId::SettingsThemeColors))
                            .modern_type(SETTINGS_TITLE)
                            .font_weight(weight::EMPHASIS)
                            .text_color(style::color(ColorRole::Text)),
                    )
                    .child(
                        text(move || copy.text(caption(feedback.get().preferences.theme_preset)))
                            .modern_type(crate::style::typography::SETTINGS_INTRO)
                            .text_color(style::color(ColorRole::Muted)),
                    ),
            )
            .child(
                style::quiet_scroll_x()
                    .w_full()
                    .fading_edge_length(|| nsh_core::FadingEdge {
                        start: px(16.0),
                        end: px(16.0),
                    })
                    .child(options),
            );
    }
    let mut options = view()
        .flex_row()
        .flex_wrap()
        .w(px(SETTINGS_CHOICES))
        .max_w(percentage(1.0))
        .gap(px(10.0))
        .style_when(|| window().width.0 <= SETTINGS_STACK_WINDOW, |s| s.w_full());
    for preset in ThemePreset::ALL {
        options = options.child(option(panel.clone(), preset));
    }
    crate::style::setting_row(
        move || copy.text(MessageId::SettingsThemeColors),
        None::<fn() -> String>,
        options,
    )
}

fn option(panel: SettingsPanel, value: ThemePreset) -> impl IntoElement {
    let feedback = panel.feedback;
    let copy = panel.copy;
    let blocked = panel.interaction_blocked();
    let label = caption(value);
    let palette = morino_ui_kit::design::preset_palette(value);
    let is_selected = move || feedback.get().preferences.theme_preset == value;
    let swatch = if super::navigation::mobile_pruned() {
        view()
            .w(px(38.0))
            .h(px(38.0))
            .flex_none()
            .p(px(2.5))
            .rounded_full()
            .border(px(2.0))
            .border_color(move || {
                if is_selected() {
                    AdaptiveColor::from(style::color(ColorRole::Accent))
                } else {
                    AdaptiveColor::TRANSPARENT
                }
            })
            .child(
                view()
                    .flex_1()
                    .w_full()
                    .h_full()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border(px(1.0))
                    .border_color(style::surface_border())
                    .bg(pair(palette.swatch[0], palette.swatch[1]))
                    .child(
                        style::icon("check")
                            .size(px(14.0))
                            .text_color(pair(palette.swatch_ink[0], palette.swatch_ink[1]))
                            .style_when(move || !is_selected(), |s| s.opacity(0.0)),
                    ),
            )
    } else {
        view()
            .w(px(SETTINGS_SWATCH))
            .h(px(SETTINGS_SWATCH))
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(SETTINGS_SWATCH))
            .border(px(1.0))
            .border_color(style::line_border())
            .bg(pair(palette.swatch[0], palette.swatch[1]))
            .child(
                style::icon("check")
                    .text_color(pair(palette.swatch_ink[0], palette.swatch_ink[1]))
                    .style_when(move || !is_selected(), |s| s.opacity(0.0)),
            )
    };
    style::press_feedback(
        style::selectable_card()
            // NSH flex_none preserves the previous zero basis; reset it first.
            .flex_auto()
            .flex_none()
            .items_center()
            .justify_center()
            .min_w(px(SETTINGS_SWATCH_OPTION))
            .px(px(2.0))
            .py(px(space::XS))
            .rounded_full()
            .style_when(super::navigation::mobile_pruned, |s| {
                s.flex_1()
                    .min_w(px(44.0))
                    .min_h(px(style::mobile_touch_target()))
                    .px(px(0.0))
                    .py(px(space::XS))
                    .rounded_full()
            })
            // A swatch is a circular choice, not a rectangular selectable card.
            .border(px(0.0))
            .bg(AdaptiveColor::TRANSPARENT)
            .hover(|s| s.bg(style::wash_surface()))
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .selected(is_selected)
            .selected_style(|s| {
                s.bg(AdaptiveColor::TRANSPARENT)
                    .text_color(style::color(ColorRole::Text))
            })
            .accessibility_label(move || Some(copy.text(label).into()))
            .on_press(move || {
                if !blocked.get() {
                    panel.choose_preset(value);
                }
            })
            .child(swatch),
        0.94,
    )
}

fn caption(value: ThemePreset) -> MessageId {
    match value {
        ThemePreset::Original => MessageId::ThemePresetOriginal,
        ThemePreset::Blue => MessageId::ThemePresetBlue,
        ThemePreset::Indigo => MessageId::ThemePresetIndigo,
        ThemePreset::Violet => MessageId::ThemePresetViolet,
        ThemePreset::Rose => MessageId::ThemePresetRose,
        ThemePreset::Amber => MessageId::ThemePresetAmber,
        ThemePreset::Green => MessageId::ThemePresetGreen,
    }
}

fn pair(light: &'static str, dark: &'static str) -> AdaptiveColor {
    AdaptiveColor::rgb(rgb(light), rgb(dark))
}

fn rgb(hex: &str) -> u32 {
    u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or_default()
}
