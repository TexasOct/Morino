//! Exterior-only material controls, using the same selection/writer as appearance.
use morino_domain::settings::material::MaterialIntensity;
use morino_ui_kit::{
    badge::{BadgeTone, chip},
    control::{slider_bar, switch},
    style::{self, ColorRole, ModernStyled, space, typography::KEYBOARD_FAMILY},
};
use nsh_base::SliderValue;
use nsh_core::prelude::*;

use super::panel::SettingsPanel;
use crate::style::{
    dimension::{SETTINGS_CHOICES, SETTINGS_ROW_INSET_Y},
    typography::{SETTINGS_NOTE, SETTINGS_ROW},
};

pub(super) fn controls(panel: SettingsPanel) -> impl IntoElement {
    let copy = panel.copy;
    let feedback = panel.feedback;
    let blocked = panel.interaction_blocked();
    let vibrancy = style::vibrancy_active();
    let unavailable =
        computed(move || !feedback.get().preferences.materials.enabled || !vibrancy());
    let enabled = computed(move || feedback.get().preferences.materials.enabled);
    let choose = panel.clone();
    let change_intensity = panel.clone();
    view()
        .flex_col()
        .py(px(SETTINGS_ROW_INSET_Y))
        .modern_type(SETTINGS_ROW)
        .child(
            switch(
                move || enabled.get(),
                move || blocked.get(),
                move || copy.text(crate::i18n::SettingsMessage::SettingsMaterial),
                move |next| {
                    if !blocked.get() {
                        style::animate_disclosure();
                        choose.choose_material_enabled(next);
                    }
                },
            )
            .disabled_style(|s| s.opacity(1.0))
            .child(crate::style::setting_label_stack(
                move || copy.text(crate::i18n::SettingsMessage::SettingsMaterial),
                Some(move || copy.text(crate::i18n::SettingsMessage::SettingsMaterialHint)),
            )),
        )
        .child(
            crate::style::settings_hairline()
                .mt(px(space::SM))
                .style_when(move || !enabled.get(), |s| s.hidden()),
        )
        .child(
            view()
                .flex_row()
                .justify_between()
                .items_center()
                .w_full()
                .pt(px(space::SM))
                .gap(px(space::MD))
                .style_when(move || !enabled.get(), |s| s.hidden())
                .opacity(move || if unavailable.get() { 0.4_f32 } else { 1.0 })
                .child(
                    text(move || {
                        copy.text(crate::i18n::SettingsMessage::SettingsMaterialIntensity)
                    })
                    .modern_type(SETTINGS_ROW)
                    .max_w(percentage(0.35))
                    .text_color(style::color(ColorRole::Text)),
                )
                .child(
                    slider_bar()
                        .test_id("settings-material-slider")
                        .min(0.0)
                        .max(100.0)
                        .step(1.0)
                        .value(move || {
                            SliderValue::Single(f64::from(
                                feedback.get().preferences.materials.intensity.percent(),
                            ))
                        })
                        .disabled_style(|s| s.opacity(1.0))
                        .disabled(move || blocked.get() || unavailable.get())
                        .accessibility_label(move || {
                            Some(
                                copy.text(crate::i18n::SettingsMessage::SettingsMaterialIntensity)
                                    .into(),
                            )
                        })
                        .max_w(px(SETTINGS_CHOICES))
                        .ml(auto())
                        // Change fires for every drag update, not just pointer release.
                        // Publishing is synchronous; the shared writer coalesces disk I/O.
                        .on_change(move |value: &SliderValue| {
                            if blocked.get() || unavailable.get() {
                                return;
                            }
                            if let SliderValue::Single(percent) = *value
                                && percent.is_finite()
                                && (0.0..=100.0).contains(&percent)
                                && let Some(intensity) =
                                    MaterialIntensity::new(percent.round() as u8)
                            {
                                change_intensity.choose_material_intensity(intensity);
                            }
                        }),
                )
                .child(
                    chip(BadgeTone::Neutral)
                        .test_id("settings-material-intensity-value")
                        .w(px(48.0))
                        .py(px(3.0))
                        .px(px(6.0))
                        .rounded_full()
                        .border(px(1.0))
                        .border_color(style::line_border())
                        .justify_center()
                        .bg(style::color(ColorRole::Pane))
                        .child(
                            text(move || {
                                format!(
                                    "{}%",
                                    feedback.get().preferences.materials.intensity.percent()
                                )
                            })
                            .modern_type(SETTINGS_NOTE)
                            .tabular_nums()
                            .font_family(KEYBOARD_FAMILY)
                            .text_color(style::color(ColorRole::Body)),
                        ),
                ),
        )
}
