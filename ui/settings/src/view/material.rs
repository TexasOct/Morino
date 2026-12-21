//! Exterior-only material controls, using the same selection/writer as appearance.
use nsh_base::SliderValue;
use nsh_core::prelude::*;
use octarium_domain::settings::material::MaterialIntensity;
use octarium_i18n::message::MessageId as T;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space};
use octarium_ui_kit::{
    badge::{BadgeTone, chip},
    control::{slider_bar, switch},
};

use super::panel::SettingsPanel;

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
        .py(px(dimension::SETTINGS_ROW_INSET_Y))
        .modern_type(style::typography::SETTINGS_ROW)
        .child(
            switch(
                move || enabled.get(),
                move || blocked.get(),
                move || copy.text(T::SettingsMaterial),
                move |next| {
                    if !blocked.get() {
                        style::animate_disclosure();
                        choose.choose_material_enabled(next);
                    }
                },
            )
            .disabled_style(|s| s.opacity(1.0))
            .child(
                text(move || copy.text(T::SettingsMaterial))
                    .modern_type(style::typography::SETTINGS_TITLE)
                    .font_weight(style::weight::EMPHASIS),
            ),
        )
        .child(
            view()
                .flex_row()
                .justify_between()
                .items_center()
                .w_full()
                .mt(px(space::SM))
                .pt(px(space::SM))
                .border_t(px(dimension::BORDER))
                .border_color(style::color(ColorRole::SoftBorder))
                .gap(px(space::MD))
                .style_when(move || !enabled.get(), |s| s.hidden())
                .opacity(move || if unavailable.get() { 0.4_f32 } else { 1.0 })
                .child(
                    text(move || copy.text(T::SettingsMaterialIntensity))
                        .modern_type(style::typography::SETTINGS_ROW)
                        .max_w(percentage(0.35)),
                )
                .child(
                    slider_bar()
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
                            Some(copy.text(T::SettingsMaterialIntensity).into())
                        })
                        .max_w(px(dimension::SETTINGS_CHOICES))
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
                        .w(px(48.0))
                        .py(px(3.0))
                        .px(px(6.0))
                        .justify_center()
                        .bg(style::color(ColorRole::Pane))
                        .border_color(style::color(ColorRole::SoftBorder))
                        .child(
                            text(move || {
                                format!(
                                    "{}%",
                                    feedback.get().preferences.materials.intensity.percent()
                                )
                            })
                            .modern_type(style::typography::SETTINGS_NOTE)
                            .tabular_nums()
                            .font_family(style::typography::KEYBOARD_FAMILY)
                            .text_color(style::color(ColorRole::Body)),
                        ),
                ),
        )
}
