//! Accent choices project the domain palette, never a second view-owned table.
use nsh_core::prelude::*;
use octarium_domain::settings::appearance::ThemePreset;
use octarium_i18n::message::MessageId as T;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space};

use super::panel::SettingsPanel;

pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    let mut options = view()
        .flex_row()
        .flex_wrap()
        .w(px(dimension::SETTINGS_CHOICES))
        .max_w(percentage(1.0))
        .gap(px(10.0))
        .style_when(
            || window().width.0 <= dimension::SETTINGS_STACK_WINDOW,
            |s| s.w_full(),
        )
        .style_when(super::navigation::mobile_pruned, |s| {
            s.gap(px(0.0)).gap_y(px(space::XS))
        });
    for preset in ThemePreset::ALL {
        options = options.child(option(panel.clone(), preset));
    }
    octarium_ui_kit::row::setting_row(
        move || copy.text(T::SettingsThemeColors),
        None::<fn() -> String>,
        options,
    )
}

fn option(panel: SettingsPanel, value: ThemePreset) -> impl IntoElement {
    let feedback = panel.feedback;
    let copy = panel.copy;
    let blocked = panel.interaction_blocked();
    let label = caption(value);
    let palette = octarium_ui_kit::design::preset_palette(value);
    style::selectable_card()
        // NSH flex_none preserves the previous zero basis; reset it first.
        .flex_auto()
        .flex_none()
        .min_w(px(dimension::SETTINGS_SWATCH_OPTION))
        .px(px(2.0))
        .py(px(space::XS))
        .style_when(super::navigation::mobile_pruned, |s| {
            s.w(percentage(0.25))
                .min_w(px(64.0))
                .min_h(px(style::mobile_touch_target()))
                .px(px(4.0))
                .py(px(space::SM))
                .rounded(px(style::shape::MOBILE_ROW))
                .border_curve(style::mobile_border_curve())
        })
        // A swatch is a circular choice, not a rectangular selectable card.
        .border(px(0.0))
        .bg(AdaptiveColor::TRANSPARENT)
        .border_color(AdaptiveColor::TRANSPARENT)
        .hover(|s| s.bg(style::color(ColorRole::Hover)))
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .selected(move || feedback.get().preferences.theme_preset == value)
        .selected_style(|s| {
            s.bg(AdaptiveColor::TRANSPARENT)
                .text_color(style::color(ColorRole::Text))
                .border_color(AdaptiveColor::TRANSPARENT)
        })
        .accessibility_label(move || Some(copy.text(label).into()))
        .on_press(move || {
            if !blocked.get() {
                panel.choose_preset(value);
            }
        })
        .child(
            view()
                .flex_col()
                .items_center()
                .w_full()
                .child(
                    view()
                        .w(px(dimension::SETTINGS_SWATCH))
                        .h(px(dimension::SETTINGS_SWATCH))
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .rounded(px(dimension::SETTINGS_SWATCH))
                        .style_when(super::navigation::mobile_pruned, |s| {
                            s.w(px(34.0)).h(px(34.0)).rounded_full()
                        })
                        .border(px(dimension::BORDER))
                        .border_color(style::color(if palette.swatch_strong_border {
                            ColorRole::InputBorder
                        } else {
                            ColorRole::SoftBorder
                        }))
                        .bg(pair(palette.swatch[0], palette.swatch[1]))
                        .child(
                            style::icon("check")
                                .text_color(pair(palette.swatch_ink[0], palette.swatch_ink[1]))
                                .style_when(
                                    move || feedback.get().preferences.theme_preset != value,
                                    |s| s.opacity(0.0),
                                ),
                        ),
                )
                .child(
                    text(move || copy.text(label))
                        .modern_type(style::typography::SETTINGS_SWATCH_LABEL)
                        .text_center()
                        .mt(px(space::XS)),
                ),
        )
}

fn caption(value: ThemePreset) -> T {
    match value {
        ThemePreset::Original => T::ThemePresetOriginal,
        ThemePreset::Blue => T::ThemePresetBlue,
        ThemePreset::Indigo => T::ThemePresetIndigo,
        ThemePreset::Violet => T::ThemePresetViolet,
        ThemePreset::Rose => T::ThemePresetRose,
        ThemePreset::Amber => T::ThemePresetAmber,
        ThemePreset::Green => T::ThemePresetGreen,
    }
}

fn pair(light: &'static str, dark: &'static str) -> AdaptiveColor {
    AdaptiveColor::rgb(rgb(light), rgb(dark))
}

fn rgb(hex: &str) -> u32 {
    u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or_default()
}
