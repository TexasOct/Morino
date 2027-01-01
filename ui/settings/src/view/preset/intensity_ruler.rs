//! Tactile 1–9 theme tint intensity ruler with magnetic detent damping,
//! velocity-aware spring settle, elastic edge overscroll, odometer numeral roll,
//! wheel/keyboard stepping, and native haptic feedback.

use std::f32::consts::TAU;

use morino_domain::settings::appearance::{ThemeIntensity, ThemePreset};
use morino_ui_kit::{
    design::{motion, weight},
    style::{self, ColorRole, ModernStyled, space, typography},
};
use nsh_core::{
    AccessibilityRole, AccessibilityValue, Haptic, HapticImpact, element::AnimatedValue,
    keyboard::KeyEvent, prelude::*,
};

use super::super::panel::SettingsPanel;
use crate::i18n::SettingsMessage;

const STOPS: usize = 9;
const MAX_U: f32 = (STOPS - 1) as f32;
const SIDE_INSET: f32 = 18.0;
const TICK_ROW_INSET: f32 = SIDE_INSET - 1.5;
const WHEEL_THRESHOLD_PT: f32 = 20.0;
const DETENT_PULL: f32 = 0.14;
const RUBBER_MAX_PX: f32 = 10.0;
const RUBBER_DECAY_PX: f32 = 36.0;
const MOMENTUM_FACTOR: f32 = 0.045;
const MOMENTUM_MAX_STOPS: f32 = 0.65;

/// Strictly monotonic detent curve creating thick magnetic wells around each
/// integer stop (`0..=8`) and crisp breakaway across each midpoint ridge.
pub(super) fn detent_damped_position(u: f32) -> f32 {
    let clamped = u.clamp(0.0, MAX_U);
    let nearest = clamped.round();
    let local = clamped - nearest;
    nearest + (local - DETENT_PULL * (TAU * local).sin())
}

/// Asymptotic rubber-band displacement past either end of the ruler track.
pub(super) fn rubber_band_overscroll(excess_px: f32) -> f32 {
    if excess_px == 0.0 {
        return 0.0;
    }
    excess_px.signum() * RUBBER_MAX_PX * (1.0 - (-excess_px.abs() / RUBBER_DECAY_PX).exp())
}

/// Projects slight release flick velocity onto `continuous_u` and snaps to `1..=9`.
pub(super) fn commit_stop_with_momentum(
    continuous_u: f32,
    velocity_px_per_sec: f32,
    step_px: f32,
) -> u8 {
    let safe_step = step_px.max(1.0);
    let boost = ((velocity_px_per_sec / safe_step) * MOMENTUM_FACTOR)
        .clamp(-MOMENTUM_MAX_STOPS, MOMENTUM_MAX_STOPS);
    let level = (continuous_u + boost).round() as i32 + 1;
    level.clamp(
        i32::from(ThemeIntensity::MIN),
        i32::from(ThemeIntensity::MAX),
    ) as u8
}

fn stop_x(level: ThemeIntensity, usable_span: f32) -> f32 {
    level.normalized() * usable_span.max(0.0)
}

fn fire_stop_haptic(level: ThemeIntensity) {
    if level.level() == ThemeIntensity::DEFAULT_LEVEL {
        haptic(Haptic::Impact(HapticImpact::Light));
    } else {
        haptic(Haptic::Selection);
    }
}

pub(super) fn intensity_popover_content(
    panel: SettingsPanel,
    preset: ThemePreset,
    is_open: impl Fn() -> bool + 'static,
) -> impl IntoElement {
    let copy = panel.copy;
    let feedback = panel.feedback;
    let blocked = panel.interaction_blocked();
    let palette = morino_ui_kit::design::preset_palette(preset);
    let is_mobile = super::super::navigation::mobile_pruned();
    let thumb_w = if is_mobile { 22.0 } else { 18.0 };
    let thumb_h = if is_mobile { 42.0 } else { 36.0 };
    let track_h = if is_mobile { 64.0 } else { 54.0 };
    let popover_w = if is_mobile { 304.0 } else { 268.0 };

    let thumb_x: AnimatedValue = animated_value(0.0);
    let thumb_scale: AnimatedValue = animated_value(1.0);
    let digit_y: AnimatedValue = animated_value(0.0);

    let track_width = signal(popover_w - 28.0);
    let initialized = signal(false);
    let wheel_acc = signal(0.0_f32);
    let hit_edge = signal(false);
    let dragging = signal(false);
    let skip_next_sync = stored(false);
    let last_continuous_u = signal(f32::from(
        feedback.get_untracked().preferences.theme_intensity.level() - ThemeIntensity::MIN,
    ));

    let usable_span = move || (track_width.get() - 2.0 * SIDE_INSET).max(0.0);
    let usable_span_untracked = move || (track_width.get_untracked() - 2.0 * SIDE_INSET).max(0.0);

    let pulse_feedback = move |dir: f32| {
        if reduce_motion() {
            thumb_scale.set(1.0);
            digit_y.set(0.0);
            return;
        }
        thumb_scale.set(1.09);
        thumb_scale.spring(1.0, Spring::from_stiffness(520.0).damping_ratio(0.62));
        let start_y = if dir >= 0.0 { 5.0 } else { -5.0 };
        digit_y.set(start_y);
        digit_y.spring(0.0, Spring::from_stiffness(460.0).damping_ratio(0.76));
    };

    let move_thumb_to = move |x: f32, stiffness: f32, damping_ratio: f32, velocity: Option<f32>| {
        if reduce_motion() {
            thumb_x.set(x);
            return;
        }
        thumb_x.spring(
            x,
            Spring {
                velocity,
                ..Spring::from_stiffness(stiffness).damping_ratio(damping_ratio)
            },
        );
    };

    // Keep the animated thumb aligned if the user resets externally (e.g. page Reset button).
    effect(move || {
        let level = feedback.get().preferences.theme_intensity;
        let span = usable_span();
        let is_init = initialized.get();
        if skip_next_sync.replace(false) {
            return;
        }
        if is_init && !dragging.get_untracked() && span > 0.0 {
            let x = stop_x(level, span);
            last_continuous_u.set(f32::from(level.level() - ThemeIntensity::MIN));
            if reduce_motion() {
                thumb_x.set(x);
            } else {
                thumb_x.spring(x, Spring::from_stiffness(460.0).damping_ratio(0.68));
            }
        }
    });

    // Clear stale drag flags on close and re-align thumb on reopen.
    effect(move || {
        if !is_open() {
            dragging.set(false);
            hit_edge.set(false);
        } else if initialized.get_untracked() {
            let level = feedback.get_untracked().preferences.theme_intensity;
            let span = usable_span_untracked();
            if span > 0.0 {
                last_continuous_u.set(f32::from(level.level() - ThemeIntensity::MIN));
                thumb_x.set(stop_x(level, span));
            }
        }
    });

    let track_grant = panel.clone();
    let track_move = panel.clone();
    let track_release = panel.clone();
    let track_wheel = panel.clone();
    let track_key = panel.clone();
    let default_reset = panel.clone();

    let commit_for = move |target_panel: &SettingsPanel,
                           next: ThemeIntensity,
                           stiffness: f32,
                           damping_ratio: f32,
                           velocity: Option<f32>| {
        let prev = feedback.get_untracked().preferences.theme_intensity;
        let target_x = stop_x(next, usable_span_untracked());
        last_continuous_u.set(f32::from(next.level() - ThemeIntensity::MIN));
        if prev != next {
            let dir = if next.level() >= prev.level() {
                1.0
            } else {
                -1.0
            };
            skip_next_sync.replace(true);
            target_panel.choose_theme_intensity(next);
            fire_stop_haptic(next);
            pulse_feedback(dir);
        }
        move_thumb_to(target_x, stiffness, damping_ratio, velocity);
    };

    let raw_u_from_local_x = move |local_x: f32| -> (f32, f32) {
        let span = usable_span_untracked().max(1.0);
        let rel = local_x - SIDE_INSET;
        let raw_u = (rel / span) * MAX_U;
        (raw_u, span)
    };

    let mut ticks = view()
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .left(px(TICK_ROW_INSET))
        .right(px(TICK_ROW_INSET))
        .flex_row()
        .items_center()
        .justify_between()
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true);

    for idx in 0..STOPS {
        let stop_level = (idx + 1) as u8;
        let is_default = stop_level == ThemeIntensity::DEFAULT_LEVEL;
        let major = view()
            .w(px(3.0))
            .h(px(22.0))
            .items_center()
            .justify_center()
            .child(
                view()
                    .w(px(2.5))
                    .rounded_full()
                    .h(move || {
                        let current = feedback.get().preferences.theme_intensity.level();
                        px(if stop_level == current {
                            22.0
                        } else if stop_level < current {
                            15.0
                        } else {
                            11.0
                        })
                    })
                    .bg(move || {
                        let current = feedback.get().preferences.theme_intensity.level();
                        if stop_level <= current {
                            AdaptiveColor::from(style::color(ColorRole::Accent))
                        } else {
                            AdaptiveColor::from(style::color(ColorRole::Muted))
                        }
                    })
                    .opacity(move || {
                        let current = feedback.get().preferences.theme_intensity.level();
                        if stop_level == current {
                            1.0_f32
                        } else if stop_level < current {
                            0.72_f32
                        } else {
                            0.26_f32
                        }
                    })
                    .style_when(
                        || !reduce_motion(),
                        |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                    ),
            )
            .child(is_default.then(|| {
                view()
                    .absolute()
                    .bottom(px(-7.0))
                    .w(px(3.5))
                    .h(px(3.5))
                    .rounded_full()
                    .bg(style::color(ColorRole::Accent))
                    .opacity(move || {
                        if feedback.get().preferences.theme_intensity.level()
                            == ThemeIntensity::DEFAULT_LEVEL
                        {
                            1.0_f32
                        } else {
                            0.45_f32
                        }
                    })
            }));
        ticks = ticks.child(major);

        if idx + 1 < STOPS {
            ticks = ticks.child(
                view()
                    .w(px(1.5))
                    .h(px(6.0))
                    .rounded_full()
                    .bg(style::color(ColorRole::Muted))
                    .opacity(0.15),
            );
        }
    }

    let thumb = view()
        .absolute()
        .top(px((track_h - thumb_h) * 0.5))
        .left(px(SIDE_INSET - thumb_w * 0.5))
        .w(px(thumb_w))
        .h(px(thumb_h))
        .rounded_full()
        .border(px(0.5))
        .border_color(style::surface_border())
        .bg(style::color(ColorRole::SelectedRow))
        .shadow(style::glass_lifted_shadows())
        .style_when(dark, |s| s.shadow(style::glass_lifted_shadows_for(true)))
        .items_center()
        .justify_center()
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .bind_translate_x(&thumb_x)
        .bind_scale(&thumb_scale)
        .child(
            view()
                .w(px(2.5))
                .h(px(if is_mobile { 18.0 } else { 16.0 }))
                .rounded_full()
                .bg(style::color(ColorRole::Accent)),
        );

    let track = view()
        .test_id("settings-theme-intensity-track")
        .relative()
        .w_full()
        .h(px(track_h))
        .rounded(px(14.0))
        .border_curve(BorderCurve::Continuous)
        .border(px(0.5))
        .border_color(style::line_border())
        .bg(style::color(ColorRole::Inset))
        .overflow_hidden()
        .focusable(true)
        .accessible(true)
        .role(AccessibilityRole::Adjustable)
        .disabled_style(|s| s.opacity(1.0))
        .disabled(move || blocked.get())
        .label(move || copy.text(SettingsMessage::SettingsThemeIntensity))
        .accessibility_value(move || {
            let level = feedback.get().preferences.theme_intensity.level();
            let text = copy.format(
                SettingsMessage::SettingsThemeIntensityValue,
                &[("level", level.to_string())],
            );
            Some(AccessibilityValue {
                min: Some(f32::from(ThemeIntensity::MIN)),
                max: Some(f32::from(ThemeIntensity::MAX)),
                now: Some(f32::from(level)),
                text: Some(text.into()),
                ..AccessibilityValue::default()
            })
        })
        .focus_visible(|s| s.border_color(style::color(ColorRole::Focus)))
        .on_layout(move |bounds: &Bounds<Points>| {
            let width = bounds.size.width.0;
            if width > 0.0 {
                track_width.set(width);
                if !initialized.get_untracked() {
                    initialized.set(true);
                    let level = feedback.get_untracked().preferences.theme_intensity;
                    let span = (width - 2.0 * SIDE_INSET).max(0.0);
                    thumb_x.set(stop_x(level, span));
                }
            }
        })
        .claim_touches(TouchClaim::on_start().ask(move |request: &ClaimRequest| {
            if !blocked.get_untracked() {
                request.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(move |e: &ResponderEvent| {
            if blocked.get_untracked() {
                return;
            }
            dragging.set(true);
            hit_edge.set(false);
            let (raw_u, _span) = raw_u_from_local_x(e.location.x.0);
            let snapped = ThemeIntensity::clamped((raw_u.clamp(0.0, MAX_U).round() as u8) + 1);
            commit_for(&track_grant, snapped, 520.0, 0.72, None);
        })
        .on_responder_move(move |e: &ResponderEvent| {
            if blocked.get_untracked() {
                return;
            }
            let (raw_u, span) = raw_u_from_local_x(e.location.x.0);
            let step_px = span / MAX_U;
            if (0.0..=MAX_U).contains(&raw_u) {
                hit_edge.set(false);
                let damped = detent_damped_position(raw_u);
                last_continuous_u.set(raw_u);
                thumb_x.set(damped * step_px);
            } else {
                let excess_px = if raw_u < 0.0 {
                    raw_u * step_px
                } else {
                    (raw_u - MAX_U) * step_px
                };
                let edge_x = if raw_u < 0.0 { 0.0 } else { span };
                last_continuous_u.set(raw_u.clamp(0.0, MAX_U));
                thumb_x.set(edge_x + rubber_band_overscroll(excess_px));
                if !hit_edge.get_untracked() {
                    hit_edge.set(true);
                    haptic(Haptic::Impact(HapticImpact::Soft));
                }
            }
            let next_level = ThemeIntensity::clamped((raw_u.clamp(0.0, MAX_U).round() as u8) + 1);
            let prev = feedback.get_untracked().preferences.theme_intensity;
            if prev != next_level {
                let dir = if next_level.level() >= prev.level() {
                    1.0
                } else {
                    -1.0
                };
                skip_next_sync.replace(true);
                track_move.choose_theme_intensity(next_level);
                fire_stop_haptic(next_level);
                pulse_feedback(dir);
            }
        })
        .on_responder_release(move |e: &ResponderEvent| {
            dragging.set(false);
            hit_edge.set(false);
            if blocked.get_untracked() {
                return;
            }
            let span = usable_span_untracked().max(1.0);
            let step_px = span / MAX_U;
            let final_level = ThemeIntensity::clamped(commit_stop_with_momentum(
                last_continuous_u.get_untracked(),
                e.gesture.vx,
                step_px,
            ));
            let v = e.gesture.vx.clamp(-900.0, 900.0);
            commit_for(&track_release, final_level, 460.0, 0.66, Some(v));
        })
        .on_responder_terminate(move |e: &ResponderEvent| {
            dragging.set(false);
            hit_edge.set(false);
            let span = usable_span_untracked().max(1.0);
            let step_px = span / MAX_U;
            let final_level = ThemeIntensity::clamped(commit_stop_with_momentum(
                last_continuous_u.get_untracked(),
                e.gesture.vx,
                step_px,
            ));
            commit_for(&panel, final_level, 460.0, 0.66, None);
        })
        .on_wheel(move |e: &WheelEvent| {
            if blocked.get_untracked() {
                return;
            }
            let delta = e.delta.points(px(WHEEL_THRESHOLD_PT));
            let raw_delta = if delta.x.0.abs() > delta.y.0.abs() {
                delta.x.0
            } else {
                -delta.y.0
            };
            if !raw_delta.is_finite() || raw_delta == 0.0 {
                return;
            }
            let mut acc = wheel_acc.get_untracked() + raw_delta;
            let current = feedback.get_untracked().preferences.theme_intensity.level() as i32;
            let steps = (acc / WHEEL_THRESHOLD_PT) as i32;
            if steps != 0 {
                acc -= steps as f32 * WHEEL_THRESHOLD_PT;
                wheel_acc.set(acc);
                let next = ThemeIntensity::clamped((current + steps).clamp(1, 9) as u8);
                commit_for(&track_wheel, next, 480.0, 0.70, None);
            } else {
                wheel_acc.set(acc);
                if !reduce_motion() {
                    let span = usable_span_untracked();
                    let base_x = stop_x(feedback.get_untracked().preferences.theme_intensity, span);
                    let nudge = (acc / WHEEL_THRESHOLD_PT) * 4.0;
                    thumb_x.set((base_x + nudge).clamp(-4.0, span + 4.0));
                }
            }
        })
        .on_key_down(move |e: &KeyEvent| {
            if blocked.get_untracked() {
                return;
            }
            let current = feedback.get_untracked().preferences.theme_intensity.level();
            let target = match e.key.as_ref() {
                "ArrowLeft" | "ArrowDown" => {
                    Some(current.saturating_sub(1).max(ThemeIntensity::MIN))
                }
                "ArrowRight" | "ArrowUp" => Some((current + 1).min(ThemeIntensity::MAX)),
                "Home" => Some(ThemeIntensity::MIN),
                "End" => Some(ThemeIntensity::MAX),
                k if k.len() == 1 => k
                    .bytes()
                    .next()
                    .filter(|b| (b'1'..=b'9').contains(b))
                    .map(|b| b - b'0'),
                _ => None,
            };
            if let Some(level) = target {
                commit_for(
                    &track_key,
                    ThemeIntensity::clamped(level),
                    500.0,
                    0.72,
                    None,
                );
            }
        })
        .child(ticks)
        .child(thumb);

    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(space::SM))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(7.0))
                .min_w(px(0.0))
                .child(
                    view()
                        .w(px(10.0))
                        .h(px(10.0))
                        .flex_none()
                        .rounded_full()
                        .border(px(0.5))
                        .border_color(style::surface_border())
                        .bg(super::pair(palette.swatch[0], palette.swatch[1])),
                )
                .child(
                    text(move || copy.text(super::caption(preset)))
                        .modern_type(typography::BODY_SMALL)
                        .font_weight(weight::EMPHASIS)
                        .text_color(style::color(ColorRole::Text)),
                )
                .child(
                    text(move || copy.text(SettingsMessage::SettingsThemeIntensity))
                        .modern_type(typography::SMALL)
                        .text_color(style::color(ColorRole::Muted)),
                ),
        )
        .child(
            view()
                .test_id("settings-theme-intensity-value")
                .min_w(px(38.0))
                .h(px(24.0))
                .px(px(8.0))
                .rounded(px(7.0))
                .border(px(0.5))
                .border_color(style::line_border())
                .bg(style::color(ColorRole::Inset))
                .items_center()
                .justify_center()
                .overflow_hidden()
                .child(
                    text(move || {
                        feedback
                            .get()
                            .preferences
                            .theme_intensity
                            .level()
                            .to_string()
                    })
                    .modern_type(typography::BODY_SMALL)
                    .font_weight(weight::STRONG)
                    .tabular_nums()
                    .text_color(style::color(ColorRole::Text))
                    .bind_translate_y(&digit_y),
                ),
        );

    let footer = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(space::XS))
        .child(
            text(move || copy.text(SettingsMessage::SettingsThemeIntensitySubtle))
                .modern_type(typography::CAPTION)
                .text_color(style::color(ColorRole::Quiet)),
        )
        .child(style::press_feedback(
            nsh_base::button()
                .test_id("settings-theme-intensity-default")
                .h(px(22.0))
                .px(px(8.0))
                .rounded_full()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .bg(move || {
                    if feedback.get().preferences.theme_intensity.level()
                        == ThemeIntensity::DEFAULT_LEVEL
                    {
                        AdaptiveColor::TRANSPARENT
                    } else {
                        style::wash_surface()
                    }
                })
                .hover(|s| s.bg(style::hover_surface()))
                .disabled_style(|s| s.opacity(1.0))
                .disabled(move || blocked.get())
                .accessibility_label(move || {
                    Some(
                        copy.text(SettingsMessage::SettingsThemeIntensityReset)
                            .into(),
                    )
                })
                .on_press(move || {
                    if !blocked.get_untracked() {
                        commit_for(&default_reset, ThemeIntensity::default(), 500.0, 0.72, None);
                    }
                })
                .child(
                    text(move || {
                        format!(
                            "{} · {}",
                            copy.text(SettingsMessage::SettingsThemeIntensityDefault),
                            ThemeIntensity::DEFAULT_LEVEL
                        )
                    })
                    .modern_type(typography::CAPTION)
                    .tabular_nums()
                    .font_weight(weight::MEDIUM)
                    .text_color(move || {
                        if feedback.get().preferences.theme_intensity.level()
                            == ThemeIntensity::DEFAULT_LEVEL
                        {
                            style::color(ColorRole::Accent)
                        } else {
                            style::color(ColorRole::Muted)
                        }
                    }),
                ),
            motion::PRESS_SCALE,
        ))
        .child(
            text(move || copy.text(SettingsMessage::SettingsThemeIntensityVivid))
                .modern_type(typography::CAPTION)
                .text_color(style::color(ColorRole::Quiet)),
        );

    view()
        .test_id("settings-theme-intensity-popover")
        .flex_col()
        .w(px(popover_w))
        .p(px(14.0))
        .gap(px(12.0))
        .rounded(px(16.0))
        .border_curve(BorderCurve::Continuous)
        .border(px(0.5))
        .border_color(style::surface_border())
        .bg(style::surface_fill(style::SurfaceRole::Popover))
        .shadow(style::glass_popover_shadows())
        .style_when(dark, |s| s.shadow(style::glass_popover_shadows_for(true)))
        .child(header)
        .child(track)
        .child(footer)
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use morino_domain::settings::locale::SupportedLocale;
    use morino_i18n::{I18n, message::UiValue};
    use nsh_core::{ApproxTextEngine, Core, EventKind, EventPayload, MountItem, element::Root};

    use super::*;

    #[test]
    fn detent_curve_is_monotonic_wells_at_stops_and_passes_midpoints() {
        let mut prev = -1.0_f32;
        for step in 0..=800 {
            let u = step as f32 / 100.0;
            let y = detent_damped_position(u);
            assert!(
                y >= prev - 1e-5,
                "curve must stay monotonic at u={u}: {prev} -> {y}"
            );
            prev = y;
        }
        for stop in 0..=8 {
            assert!((detent_damped_position(stop as f32) - stop as f32).abs() < 1e-5);
        }
        for mid in 0..8 {
            let m = mid as f32 + 0.5;
            assert!((detent_damped_position(m) - m).abs() < 1e-5);
        }
        // Slope near a stop is strongly damped (< 0.25) relative to un-damped motion (1.0).
        let near_stop = detent_damped_position(3.05) - detent_damped_position(3.0);
        assert!(
            near_stop / 0.05 < 0.25,
            "expected thick detent well near stop, got slope {}",
            near_stop / 0.05
        );
    }

    #[test]
    fn rubber_band_is_symmetric_and_bounded() {
        assert_eq!(rubber_band_overscroll(0.0), 0.0);
        assert!((rubber_band_overscroll(20.0) + rubber_band_overscroll(-20.0)).abs() < 1e-5);
        assert!(rubber_band_overscroll(500.0) < RUBBER_MAX_PX);
        assert!(rubber_band_overscroll(-500.0) > -RUBBER_MAX_PX);
        assert!(rubber_band_overscroll(60.0) > rubber_band_overscroll(20.0));
    }

    #[test]
    fn momentum_commit_projects_velocity_and_clamps_to_domain_bounds() {
        assert_eq!(commit_stop_with_momentum(4.0, 0.0, 28.0), 5);
        assert_eq!(commit_stop_with_momentum(4.2, 400.0, 28.0), 6);
        assert_eq!(commit_stop_with_momentum(3.8, -400.0, 28.0), 4);
        assert_eq!(commit_stop_with_momentum(-0.4, -2000.0, 28.0), 1);
        assert_eq!(commit_stop_with_momentum(8.4, 2000.0, 28.0), 9);
    }

    #[test]
    fn popover_opens_steps_with_keyboard_and_resets_default_stop() {
        thread_local! {
            static PANEL: RefCell<Option<SettingsPanel>> = const { RefCell::new(None) };
        }

        #[component]
        fn RulerFixture() -> impl IntoElement {
            let catalog = Rc::new(RefCell::new(I18n::new(SupportedLocale::EnUs)));
            let panel = SettingsPanel::new(Err("fixture".into())).with_app_version("0.1.0-test");
            panel.set_copy(Rc::new(move |id, args| {
                let mut i18n = catalog.borrow_mut();
                let args = args
                    .iter()
                    .map(|(k, v)| (*k, UiValue::Text(v.clone())))
                    .collect::<Vec<_>>();
                i18n.tr_ref(id, &args)
            }));
            PANEL.with(|slot| slot.replace(Some(panel.clone())));
            view()
                .w(px(640.0))
                .h(px(480.0))
                .child(super::super::category(panel))
        }

        let mut core = Core::new(
            ApproxTextEngine,
            nsh_core::Size::new(Points(640.0), Points(480.0)),
        );
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<RulerFixture>(|| ()));

        let mut violet_id = None;
        for _ in 0..6 {
            core.run_component_tasks();
            let Some(batch) = core.commit() else { continue };
            for item in batch.items {
                if let MountItem::ViewProps { id, props } = item
                    && props.accessibility.label.as_deref() == Some("Violet")
                {
                    violet_id = Some(id);
                }
            }
        }
        let panel = PANEL.with(|slot| slot.borrow().clone().expect("panel created"));
        assert_eq!(
            panel.preference_snapshot().theme_preset,
            ThemePreset::Original
        );
        assert_eq!(panel.preference_snapshot().theme_intensity.level(), 5);

        assert!(core.component_event(
            violet_id.expect("Violet swatch"),
            EventKind::Press,
            &EventPayload::None,
        ));
        let mut track_id = None;
        let mut default_id = None;
        let mut popover_id = None;
        let mut overlay_id = None;
        let mut removed = std::collections::HashSet::new();
        for _ in 0..8 {
            core.run_component_tasks();
            let Some(batch) = core.commit() else { continue };
            for item in batch.items {
                match item {
                    MountItem::Events { id, events }
                        if id != nsh_core::ROOT_ID && events.contains(EventKind::PressOutside) =>
                    {
                        overlay_id = Some(id);
                    }
                    MountItem::ViewProps { id, props } => match props.test_id.as_deref() {
                        Some("settings-theme-intensity-track") => track_id = Some(id),
                        Some("settings-theme-intensity-default") => default_id = Some(id),
                        Some("settings-theme-intensity-popover") => popover_id = Some(id),
                        _ => {}
                    },
                    MountItem::Remove { id } => {
                        removed.insert(id);
                    }
                    _ => {}
                }
            }
        }
        assert_eq!(
            panel.preference_snapshot().theme_preset,
            ThemePreset::Violet
        );
        let track = track_id.expect("intensity track mounted in popover");
        let default_btn = default_id.expect("default reset pill mounted in popover");
        let popover = popover_id.expect("popover body mounted");
        let overlay = overlay_id.expect("popover overlay mounted");

        let send_key = |core: &mut Core<ApproxTextEngine>, key: &str| {
            let mut event = KeyEvent::default();
            event.key = key.to_owned().into();
            let payload = EventPayload::Key(event);
            assert!(core.component_event(track, EventKind::KeyDown, &payload));
            for _ in 0..4 {
                core.run_component_tasks();
                let _ = core.commit();
            }
        };

        send_key(&mut core, "ArrowRight");
        assert_eq!(panel.preference_snapshot().theme_intensity.level(), 6);
        send_key(&mut core, "End");
        assert_eq!(panel.preference_snapshot().theme_intensity.level(), 9);
        send_key(&mut core, "Home");
        assert_eq!(panel.preference_snapshot().theme_intensity.level(), 1);
        send_key(&mut core, "7");
        assert_eq!(panel.preference_snapshot().theme_intensity.level(), 7);

        let bounds = core.measure(track).expect("track measured");
        let start_x = bounds.frame.size.width.0 * 0.5;
        let end_x = bounds.frame.size.width.0 - 18.0;
        let mid_y = bounds.frame.size.height.0 * 0.5;
        let touch = |phase, x, timestamp| {
            EventPayload::Touch(Box::new(nsh_core::TouchEvent {
                phase,
                timestamp,
                points: vec![nsh_core::TouchPoint {
                    id: 1,
                    target: track,
                    path: if phase == nsh_core::TouchPhase::Start {
                        vec![track, overlay, nsh_core::ROOT_ID]
                    } else {
                        Vec::new()
                    },
                    page: nsh_core::geometry::point(
                        bounds.page.x + px(x),
                        bounds.page.y + px(mid_y),
                    ),
                    location: nsh_core::geometry::point(px(x), px(mid_y)),
                    changed: true,
                    pointer_type: nsh_core::PointerType::Mouse,
                    pressure: nsh_core::TouchPoint::default_pressure(phase, true),
                    tilt_x: 0.0,
                    tilt_y: 0.0,
                    coalesced: Vec::new(),
                    eraser: false,
                    barrel: false,
                }],
                modifiers: Default::default(),
                activated: None,
            }))
        };
        for (phase, x, ts) in [
            (nsh_core::TouchPhase::Start, start_x, 10.0),
            (nsh_core::TouchPhase::Move, end_x, 26.0),
            (nsh_core::TouchPhase::End, end_x, 42.0),
        ] {
            core.component_event(nsh_core::ROOT_ID, EventKind::Touch, &touch(phase, x, ts));
            for _ in 0..4 {
                core.run_component_tasks();
                let Some(batch) = core.commit() else { continue };
                for item in batch.items {
                    if let MountItem::Remove { id } = item {
                        removed.insert(id);
                    }
                }
            }
        }
        assert_eq!(panel.preference_snapshot().theme_intensity.level(), 9);
        assert!(
            !removed.contains(&popover),
            "dragging ruler must keep popover open"
        );

        assert!(core.component_event(default_btn, EventKind::Press, &EventPayload::None));
        for _ in 0..4 {
            core.run_component_tasks();
            let _ = core.commit();
        }
        assert_eq!(panel.preference_snapshot().theme_intensity.level(), 5);
    }
}
