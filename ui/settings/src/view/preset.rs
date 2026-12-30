//! Accent choices project the domain palette, never a second view-owned table.
use morino_domain::settings::appearance::ThemePreset;
use morino_ui_kit::style::{self, ColorRole, ModernStyled, space};
use nsh_base::{OpenChangeReason, PopoverEvent};
use nsh_core::{Haptic, prelude::*};

use super::panel::SettingsPanel;
use crate::style::dimension::{
    SETTINGS_CHOICES, SETTINGS_STACK_WINDOW, SETTINGS_SWATCH, SETTINGS_SWATCH_OPTION,
};

mod intensity_ruler;

pub(super) fn category(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    let open_preset = signal(None::<ThemePreset>);
    if super::navigation::mobile_pruned() {
        let feedback = panel.feedback;
        let mut options = view()
            .flex_row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(4.0));
        for preset in ThemePreset::ALL {
            options = options.child(option(panel.clone(), preset, open_preset));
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
                    .items_start()
                    .justify_between()
                    .gap(px(space::SM))
                    .child(crate::style::setting_label_stack(
                        move || copy.text(crate::i18n::SettingsMessage::SettingsThemeColors),
                        Some(move || copy.text(crate::i18n::SettingsMessage::SettingsPresetHint)),
                    ))
                    .child(
                        text(move || {
                            let prefs = feedback.get().preferences;
                            let name = copy.text(caption(prefs.theme_preset));
                            if prefs.theme_preset == ThemePreset::Original {
                                name
                            } else {
                                format!("{name} · {}", prefs.theme_intensity.level())
                            }
                        })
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
        options = options.child(option(panel.clone(), preset, open_preset));
    }
    crate::style::setting_row(
        move || copy.text(crate::i18n::SettingsMessage::SettingsThemeColors),
        Some(move || copy.text(crate::i18n::SettingsMessage::SettingsPresetHint)),
        options,
    )
}

fn option(
    panel: SettingsPanel,
    value: ThemePreset,
    open_preset: Signal<Option<ThemePreset>>,
) -> AnyElement {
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
            .w(px(34.0))
            .h(px(34.0))
            .flex_none()
            .items_center()
            .justify_center()
            .rounded_full()
            .border(px(1.5))
            .border_color(move || {
                if is_selected() {
                    AdaptiveColor::from(style::color(ColorRole::Accent))
                } else {
                    AdaptiveColor::TRANSPARENT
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
                    .bg(pair(palette.swatch[0], palette.swatch[1]))
                    .child(
                        style::icon("check")
                            .text_color(pair(palette.swatch_ink[0], palette.swatch_ink[1]))
                            .style_when(move || !is_selected(), |s| s.opacity(0.0)),
                    ),
            )
    };
    let button = style::press_feedback(
        style::selectable_card()
            .test_id(preset_test_id(value))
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
            .child(swatch),
        0.94,
    );
    if value == ThemePreset::Original {
        return button
            .on_press(move || {
                if !blocked.get() {
                    panel.choose_preset(value);
                    open_preset.set(None);
                    haptic(Haptic::Selection);
                }
            })
            .into_element();
    }
    let popover_panel = panel.clone();
    style::animated_popover()
        .open(move || Some(open_preset.get() == Some(value)))
        .placement(Placement::Bottom)
        .align(Align::Center)
        .offset(Points(10.0))
        .margin(Points(12.0))
        .close_on_escape(true)
        .close_on_press_outside(true)
        .on_open_change(move |event: &PopoverEvent| {
            let PopoverEvent::OpenChange(next, reason) = *event else {
                return;
            };
            if reason == OpenChangeReason::TriggerPress {
                if blocked.get_untracked() {
                    return;
                }
                let already_selected = feedback.get_untracked().preferences.theme_preset == value;
                if !already_selected {
                    panel.choose_preset(value);
                    haptic(Haptic::Selection);
                    open_preset.set(Some(value));
                } else {
                    open_preset.set(if next { Some(value) } else { None });
                }
            } else if !next && open_preset.get_untracked() == Some(value) {
                open_preset.set(None);
            }
        })
        .trigger(button)
        .child(intensity_ruler::intensity_popover_content(
            popover_panel,
            value,
            move || open_preset.get() == Some(value),
        ))
        .into_element()
}

fn preset_test_id(value: ThemePreset) -> &'static str {
    match value {
        ThemePreset::Original => "settings-theme-preset-original",
        ThemePreset::Blue => "settings-theme-preset-blue",
        ThemePreset::Indigo => "settings-theme-preset-indigo",
        ThemePreset::Violet => "settings-theme-preset-violet",
        ThemePreset::Rose => "settings-theme-preset-rose",
        ThemePreset::Amber => "settings-theme-preset-amber",
        ThemePreset::Green => "settings-theme-preset-green",
    }
}

pub(super) fn caption(value: ThemePreset) -> crate::i18n::SettingsMessage {
    match value {
        ThemePreset::Original => crate::i18n::SettingsMessage::ThemePresetOriginal,
        ThemePreset::Blue => crate::i18n::SettingsMessage::ThemePresetBlue,
        ThemePreset::Indigo => crate::i18n::SettingsMessage::ThemePresetIndigo,
        ThemePreset::Violet => crate::i18n::SettingsMessage::ThemePresetViolet,
        ThemePreset::Rose => crate::i18n::SettingsMessage::ThemePresetRose,
        ThemePreset::Amber => crate::i18n::SettingsMessage::ThemePresetAmber,
        ThemePreset::Green => crate::i18n::SettingsMessage::ThemePresetGreen,
    }
}

pub(super) fn pair(light: &'static str, dark: &'static str) -> AdaptiveColor {
    AdaptiveColor::rgb(rgb(light), rgb(dark))
}

fn rgb(hex: &str) -> u32 {
    u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or_default()
}
