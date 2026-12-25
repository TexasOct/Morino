//! Accent choices project the domain palette, never a second view-owned table.
use morino_domain::settings::appearance::ThemePreset;
use morino_i18n::message::MessageId;
use morino_ui_kit::style::{self, ColorRole, shape::MOBILE_ROW, space};
use nsh_core::prelude::*;

use super::panel::SettingsPanel;
use crate::style::dimension::{
    SETTINGS_CHOICES, SETTINGS_STACK_WINDOW, SETTINGS_SWATCH, SETTINGS_SWATCH_OPTION,
};

pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    let mut options = view()
        .flex_row()
        .flex_wrap()
        .w(px(SETTINGS_CHOICES))
        .max_w(percentage(1.0))
        .gap(px(10.0))
        .style_when(|| window().width.0 <= SETTINGS_STACK_WINDOW, |s| s.w_full())
        .style_when(super::navigation::mobile_pruned, |s| {
            s.gap(px(0.0)).gap_y(px(space::XS))
        });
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
                s.w(percentage(0.25))
                    .min_w(px(64.0))
                    .min_h(px(style::mobile_touch_target()))
                    .px(px(4.0))
                    .py(px(space::SM))
                    .rounded(px(MOBILE_ROW))
                    .border_curve(style::mobile_border_curve())
            })
            // A swatch is a circular choice, not a rectangular selectable card.
            .border(px(0.0))
            .bg(AdaptiveColor::TRANSPARENT)
            .hover(|s| s.bg(style::wash_surface()))
            .disabled_style(|s| s.opacity(1.0))
            .disabled(move || blocked.get())
            .selected(move || feedback.get().preferences.theme_preset == value)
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
            .child(
                view()
                    .w(px(SETTINGS_SWATCH))
                    .h(px(SETTINGS_SWATCH))
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(px(SETTINGS_SWATCH))
                    .border(px(1.0))
                    .border_color(style::line_border())
                    .style_when(super::navigation::mobile_pruned, |s| {
                        s.w(px(34.0)).h(px(34.0)).rounded_full()
                    })
                    .bg(pair(palette.swatch[0], palette.swatch[1]))
                    .child(
                        style::icon("check")
                            .text_color(pair(palette.swatch_ink[0], palette.swatch_ink[1]))
                            .style_when(
                                move || feedback.get().preferences.theme_preset != value,
                                |s| s.opacity(0.0),
                            ),
                    ),
            ),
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
