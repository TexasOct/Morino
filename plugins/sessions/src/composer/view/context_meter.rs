//! Compact context-window readout; cumulative consumption never fills the ring.
use morino_plugin_sdk::i18n::message::UiValue;
use morino_ui_kit::{
    badge::BadgeTone,
    occlusion::Popup,
    style::{self, ColorRole, ModernStyled, space, typography, weight},
};
use nsh_base::PopoverEvent;
use nsh_core::prelude::*;

use super::{Translations, tr};
use crate::{
    reading::{
        context_usage::{ContextUsage, TokenBreakdown},
        row::SessionRow,
    },
    style::{
        dimension::{
            COMPOSER_CONTEXT_METER, COMPOSER_CONTEXT_TOOLTIP, MOBILE_COMPOSER_CONTEXT_METER,
        },
        surface::COMPOSER_INACTIVE_INK,
        typography::{COMPOSER_HINT, COMPOSER_PICKER, PICKER_DETAIL},
    },
};

const WARNING_THRESHOLD: f64 = 0.80;
const DANGER_THRESHOLD: f64 = 0.95;

pub(super) fn meter(
    row: Memo<Option<SessionRow>>,
    focused: Memo<bool>,
    copy: Translations,
) -> impl IntoElement {
    let usage =
        computed(move || row.with(|row| row.as_ref().and_then(|row| row.composer.context_usage)));
    meter_from_usage(usage, focused, copy)
}

fn meter_from_usage(
    usage: Memo<Option<ContextUsage>>,
    focused: Memo<bool>,
    copy: Translations,
) -> impl IntoElement {
    let ratio = move || {
        usage
            .get()
            .and_then(|usage| Some(usage.used? as f64 / usage.window? as f64))
    };
    let popup = Popup::new();
    let (changed, opened, closed, canceled, placed, guard) = (
        popup.clone(),
        popup.clone(),
        popup.clone(),
        popup.clone(),
        popup.clone(),
        popup,
    );
    nsh_base::popover()
        .placement(Placement::Top)
        .align(Align::End)
        .offset(px(6.0))
        .popup_style(|s| s.modern_popover().p(px(space::MD)))
        .on_open_change(move |event: &PopoverEvent| {
            if let PopoverEvent::OpenChange(open, _) = event {
                changed.open_change(*open);
            }
        })
        .on_open(move || opened.opened())
        .on_close(move || closed.closed())
        .on_cancel(move || canceled.canceled())
        .on_position(move |event: &PopoverEvent| {
            if let PopoverEvent::Position(_, bounds, _) = event {
                placed.set_bounds(bounds);
            }
        })
        .trigger(
            style::round_icon_button_with(
                view()
                    .opacity(move || {
                        if focused.get() {
                            1.0
                        } else {
                            COMPOSER_INACTIVE_INK
                        }
                    })
                    .child(
                        style::progress_ring(ratio, COMPOSER_CONTEXT_METER, move || {
                            status_color(ratio())
                        })
                        .style_when(style::is_touch_layout, |s| {
                            s.w(px(MOBILE_COMPOSER_CONTEXT_METER))
                                .h(px(MOBILE_COMPOSER_CONTEXT_METER))
                        }),
                    ),
            )
            .accessibility_label(move || Some(context_label(copy, usage.get()).into()))
            .test_id("session-context-meter"),
        )
        .child(dynamic(move || {
            view().child(guard.guard()).child(details(copy, usage))
        }))
}

fn status_color(ratio: Option<f64>) -> ColorRole {
    match ratio {
        Some(ratio) if ratio >= DANGER_THRESHOLD => ColorRole::Danger,
        Some(ratio) if ratio >= WARNING_THRESHOLD => ColorRole::Warning,
        _ => ColorRole::Accent,
    }
}

fn details(copy: Translations, usage: Memo<Option<ContextUsage>>) -> impl IntoElement {
    let ratio = move || {
        usage
            .get()
            .and_then(|usage| Some(usage.used? as f64 / usage.window? as f64))
    };
    let ratio_text = move || {
        let usage = usage.get()?;
        Some(format_percent(usage.used?, usage.window?))
    };
    let has_window = move || {
        usage
            .get()
            .is_some_and(|usage| usage.used.is_some() && usage.window.is_some())
    };
    let has_counters = move || {
        usage
            .get()
            .is_some_and(|usage| usage.last.is_some() || usage.total.is_some())
    };
    let breakdown = move || {
        let usage = usage.get()?;
        match (usage.total, usage.last) {
            (Some(total), _) if has_breakdown(&total) => Some(total),
            (_, Some(last)) if has_breakdown(&last) => Some(last),
            _ => None,
        }
    };

    view()
        .flex_col()
        .w(px(COMPOSER_CONTEXT_TOOLTIP))
        .gap(px(space::XS))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::SM))
                .child(
                    text(move || tr(copy, crate::i18n::SessionsMessage::SessionContextTitle, &[]))
                        .modern_type(COMPOSER_PICKER)
                        .font_weight(weight::EMPHASIS)
                        .text_color(style::color(ColorRole::Text)),
                )
                .child(view().flex_1())
                .child(when(
                    move || ratio_text().is_some(),
                    move || {
                        text(move || ratio_text().unwrap_or_default())
                            .modern_type(COMPOSER_PICKER)
                            .tabular_nums()
                            .font_weight(weight::EMPHASIS)
                            .text_color(move || style::color(status_color(ratio())))
                    },
                )),
        )
        .child(when(has_window, move || {
            morino_ui_kit::surface::progress_bar(
                move || ratio().unwrap_or_default() as f32,
                move || style::color(status_color(ratio())),
                Some("session-context-bar-fill"),
            )
            .test_id("session-context-bar-track")
        }))
        .child(when(has_window, move || {
            view()
                .flex_row()
                .gap(px(space::SM))
                .child(stat(
                    copy,
                    crate::i18n::SessionsMessage::SessionContextUsedLabel,
                    move || {
                        usage
                            .get()
                            .and_then(|usage| usage.used)
                            .map(compact_tokens)
                            .unwrap_or_default()
                    },
                    move || style::color(status_color(ratio())),
                ))
                .child(stat(
                    copy,
                    crate::i18n::SessionsMessage::SessionContextWindowLabel,
                    move || {
                        usage
                            .get()
                            .and_then(|usage| usage.window)
                            .map(compact_tokens)
                            .unwrap_or_default()
                    },
                    || style::color(ColorRole::Body),
                ))
                .child(stat(
                    copy,
                    crate::i18n::SessionsMessage::SessionContextRemainingLabel,
                    move || {
                        usage
                            .get()
                            .and_then(|usage| Some(usage.window?.saturating_sub(usage.used?)))
                            .map(compact_tokens)
                            .unwrap_or_default()
                    },
                    || style::color(ColorRole::Muted),
                ))
        }))
        .child(when(
            move || !has_window(),
            move || {
                text(move || context_detail_text(copy, usage.get()))
                    .modern_type(COMPOSER_HINT)
                    .text_color(style::color(ColorRole::Muted))
            },
        ))
        .child(when(has_counters, move || {
            view()
                .flex_col()
                .gap(px(space::XS))
                .pt(px(space::SM))
                .child(
                    view()
                        .flex_row()
                        .gap(px(space::SM))
                        .child(stat(
                            copy,
                            crate::i18n::SessionsMessage::SessionTokenUsageLatestLabel,
                            move || {
                                usage
                                    .get()
                                    .and_then(|usage| usage.last)
                                    .map(|b| compact_tokens(b.total))
                                    .unwrap_or_default()
                            },
                            || style::color(ColorRole::Body),
                        ))
                        .child(stat(
                            copy,
                            crate::i18n::SessionsMessage::SessionTokenUsageTotalLabel,
                            move || {
                                usage
                                    .get()
                                    .and_then(|usage| usage.total)
                                    .map(|b| compact_tokens(b.total))
                                    .unwrap_or_default()
                            },
                            || style::color(ColorRole::Body),
                        )),
                )
                .child(when(
                    move || {
                        usage
                            .get()
                            .and_then(|usage| usage.last.or(usage.total))
                            .is_some()
                    },
                    move || {
                        view()
                            .flex_row()
                            .flex_wrap()
                            .gap(px(space::XXS))
                            .child(each(
                                move || {
                                    let Some(source) = breakdown() else {
                                        return Vec::new();
                                    };
                                    BREAKDOWN_FIELDS
                                        .iter()
                                        .filter_map(|(label, field)| {
                                            let count = field(&source);
                                            (count > 0).then_some((*label, count))
                                        })
                                        .collect::<Vec<_>>()
                                },
                                |(label, _)| *label,
                                move |entry, _| {
                                    let (label, _) = entry.get_untracked();
                                    breakdown_chip(copy, label, move || {
                                        compact_tokens(entry.get().1)
                                    })
                                },
                            ))
                    },
                ))
        }))
}

type BreakdownField = (crate::i18n::SessionsMessage, fn(&TokenBreakdown) -> u64);

const BREAKDOWN_FIELDS: &[BreakdownField] = &[
    (
        crate::i18n::SessionsMessage::SessionTokenUsageInputLabel,
        |b| b.input,
    ),
    (
        crate::i18n::SessionsMessage::SessionTokenUsageCachedLabel,
        |b| b.cached_input,
    ),
    (
        crate::i18n::SessionsMessage::SessionTokenUsageCacheWriteLabel,
        |b| b.cache_write_input,
    ),
    (
        crate::i18n::SessionsMessage::SessionTokenUsageOutputLabel,
        |b| b.output,
    ),
    (
        crate::i18n::SessionsMessage::SessionTokenUsageReasoningLabel,
        |b| b.reasoning_output,
    ),
];

fn has_breakdown(breakdown: &TokenBreakdown) -> bool {
    BREAKDOWN_FIELDS
        .iter()
        .any(|(_, field)| field(breakdown) > 0)
}

fn stat(
    copy: Translations,
    label: crate::i18n::SessionsMessage,
    value: impl Fn() -> String + 'static,
    tone: impl Fn() -> style::RoleColor + 'static,
) -> impl IntoElement {
    let column = view().flex_col().flex_1().min_w(px(0.0));
    let column = match label {
        crate::i18n::SessionsMessage::SessionContextRemainingLabel => column.items_end(),
        crate::i18n::SessionsMessage::SessionContextWindowLabel => column.items_center(),
        _ => column.items_start(),
    };
    column
        .gap(px(space::XXS))
        .child(
            text(move || tr(copy, label, &[]))
                .modern_type(COMPOSER_HINT)
                .text_color(style::color(ColorRole::Quiet)),
        )
        .child(
            text(value)
                .tabular_nums()
                .modern_type(typography::TAB)
                .font_weight(weight::MEDIUM)
                .text_color(tone),
        )
}

fn breakdown_chip(
    copy: Translations,
    label: crate::i18n::SessionsMessage,
    value: impl Fn() -> String + 'static,
) -> impl IntoElement {
    morino_ui_kit::badge::chip(BadgeTone::Neutral)
        .gap(px(space::XXS))
        .bg(style::wash_surface())
        .border(px(0.0))
        .child(
            text(move || tr(copy, label, &[]))
                .modern_type(COMPOSER_HINT)
                .text_color(style::color(ColorRole::Muted)),
        )
        .child(
            text(value)
                .modern_type(PICKER_DETAIL)
                .font_weight(weight::MEDIUM)
                .text_color(style::color(ColorRole::Body)),
        )
}

fn context_detail_text(copy: Translations, usage: Option<ContextUsage>) -> String {
    match usage.and_then(|usage| Some((usage.used?, usage.window))) {
        Some((used, Some(window))) => tr(
            copy,
            crate::i18n::SessionsMessage::SessionContextDetail,
            &[
                ("used", UiValue::Text(compact_tokens(used))),
                ("window", UiValue::Text(compact_tokens(window))),
            ],
        ),
        Some((used, None)) => tr(
            copy,
            crate::i18n::SessionsMessage::SessionContextUsedOnly,
            &[("used", UiValue::Text(compact_tokens(used)))],
        ),
        None => tr(
            copy,
            crate::i18n::SessionsMessage::SessionContextUnavailable,
            &[],
        ),
    }
}

fn context_label(copy: Translations, usage: Option<ContextUsage>) -> String {
    match usage.and_then(|usage| Some((usage.used?, usage.window))) {
        Some((used, Some(window))) => tr(
            copy,
            crate::i18n::SessionsMessage::SessionContextObserved,
            &[
                ("used", UiValue::Text(compact_tokens(used))),
                ("window", UiValue::Text(compact_tokens(window))),
            ],
        ),
        Some((used, None)) => tr(
            copy,
            crate::i18n::SessionsMessage::SessionContextUsedOnly,
            &[("used", UiValue::Text(compact_tokens(used)))],
        ),
        None => tr(
            copy,
            crate::i18n::SessionsMessage::SessionContextUnavailable,
            &[],
        ),
    }
}

fn compact_tokens(count: u64) -> String {
    if count < 1000 {
        return count.to_string();
    }
    for (unit, suffix) in [(1_000_u128, 'K'), (1_000_000, 'M'), (1_000_000_000, 'B')] {
        let tenths = (u128::from(count) * 10 + unit / 2) / unit;
        if tenths < 10_000 || suffix == 'B' {
            return if tenths % 10 == 0 {
                format!("{}{suffix}", tenths / 10)
            } else {
                format!("{}.{}{suffix}", tenths / 10, tenths % 10)
            };
        }
    }
    unreachable!("the last unit is uncapped")
}

fn format_percent(used: u64, window: u64) -> String {
    let percent = 100.0 * used as f64 / window as f64;
    if used != 0 && percent < 0.1 {
        "<0.1%".into()
    } else if used < window && percent >= 99.95 {
        ">99.9%".into()
    } else {
        format!("{percent:.1}%")
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::RefCell,
        collections::HashMap,
        rc::Rc,
        time::{Duration, SystemTime},
    };

    use morino_plugin_sdk::i18n::I18n;
    use nsh_core::{ApproxTextEngine, Core, MountItem, Points, Size, element::Root};

    use super::*;

    #[test]
    fn token_counts_round_and_promote_across_k_m_b_boundaries() {
        for (count, display) in [
            (0, "0"),
            (999, "999"),
            (1_000, "1K"),
            (24_520, "24.5K"),
            (999_949, "999.9K"),
            (999_950, "1M"),
            (1_250_000, "1.3M"),
            (999_950_000, "1B"),
            (2_400_000_000, "2.4B"),
        ] {
            assert_eq!(compact_tokens(count), display);
        }
    }

    #[test]
    fn status_color_tracks_window_saturation_thresholds() {
        assert_eq!(status_color(None), ColorRole::Accent);
        assert_eq!(status_color(Some(0.50)), ColorRole::Accent);
        assert_eq!(status_color(Some(0.80)), ColorRole::Warning);
        assert_eq!(status_color(Some(0.95)), ColorRole::Danger);
        assert_eq!(status_color(Some(1.10)), ColorRole::Danger);
    }

    #[component]
    fn MeterFixture() -> impl IntoElement {
        let raw = signal(Some(ContextUsage {
            used: Some(42_000),
            window: Some(200_000),
            last: Some(TokenBreakdown {
                input: 38_000,
                cached_input: 12_000,
                cache_write_input: 0,
                output: 4_000,
                reasoning_output: 1_200,
                total: 42_000,
            }),
            total: Some(TokenBreakdown {
                input: 1_200_000,
                cached_input: 450_000,
                cache_write_input: 0,
                output: 50_000,
                reasoning_output: 12_000,
                total: 1_250_000,
            }),
        }));
        let usage = computed(move || raw.get());
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(Default::default()))),
            SignalEquals::Never,
        )
        .read_only();
        view()
            .w(px(400.0))
            .h(px(300.0))
            .p(px(20.0))
            .child(meter_from_usage(usage, computed(|| true), copy))
    }

    #[test]
    fn pressing_meter_mounts_formatted_context_and_token_breakdown_popover() {
        let clock = nsh_core::time::Clock::manual(SystemTime::UNIX_EPOCH);
        let _clock = clock.enter();
        let size = Size::new(Points(400.0), Points(300.0));
        let mut core = Core::new(ApproxTextEngine, size);
        core.set_environment(nsh_core::element::Environment {
            window: size,
            os: nsh_core::platform::Os::MacOs,
            idiom: nsh_core::platform::Idiom::Desktop,
            ..Default::default()
        });
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<MeterFixture>(|| ()));

        let mut ids = HashMap::new();
        let mut frames = HashMap::new();
        let mut texts = HashMap::new();
        let settle = |core: &mut Core<ApproxTextEngine>,
                      ids: &mut HashMap<String, nsh_core::NodeId>,
                      frames: &mut HashMap<nsh_core::NodeId, nsh_core::Bounds<Points>>,
                      texts: &mut HashMap<nsh_core::NodeId, String>| {
            for _ in 0..16 {
                let mut events = Vec::new();
                core.take_events(&mut events);
                for event in events {
                    match event {
                        nsh_core::element::JsEvent::LayoutListener {
                            host,
                            id,
                            listener,
                            frame,
                        } => core.component_layout(host, id, &listener, frame),
                        nsh_core::element::JsEvent::Event(id, kind, payload) => {
                            core.component_event(id, kind, &payload);
                        }
                        _ => {}
                    }
                }
                core.run_component_tasks();
                let Some(batch) = core.commit() else {
                    continue;
                };
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if let Some(test_id) = props.test_id {
                                ids.insert(test_id.to_string(), id);
                            }
                        }
                        MountItem::Frame { id, frame } => {
                            frames.insert(id, frame);
                        }
                        MountItem::Text { id, text, .. } => {
                            texts.insert(id, text.text.to_string());
                        }
                        MountItem::Delete { id } => {
                            texts.remove(&id);
                        }
                        _ => {}
                    }
                }
            }
        };

        settle(&mut core, &mut ids, &mut frames, &mut texts);
        let target = ids["session-context-meter"];
        core.component_event(
            target,
            nsh_core::EventKind::Press,
            &nsh_core::EventPayload::None,
        );
        clock.advance_to(nsh_core::time::now() + Duration::from_millis(700));
        settle(&mut core, &mut ids, &mut frames, &mut texts);

        let values: Vec<&str> = texts.values().map(String::as_str).collect();
        assert!(values.contains(&"21.0%"), "missing percent: {values:?}");
        for label in ["Used", "Window", "Remaining"] {
            assert!(values.contains(&label), "missing {label} label: {values:?}");
        }
        assert!(
            values.contains(&"42K") && values.contains(&"200K") && values.contains(&"158K"),
            "missing compact context values: {values:?}"
        );
        assert!(
            values.contains(&"1.3M"),
            "missing compact session total: {values:?}"
        );
        assert!(
            values.contains(&"1.2M"),
            "missing compact input breakdown: {values:?}"
        );
        assert!(
            values.contains(&"450K"),
            "missing compact cached breakdown: {values:?}"
        );
        assert!(
            values.contains(&"50K"),
            "missing compact output breakdown: {values:?}"
        );
        assert!(
            values.contains(&"12K"),
            "missing compact reasoning breakdown: {values:?}"
        );
        assert!(
            !values.contains(&"Cache write"),
            "zero breakdown fields should stay omitted: {values:?}"
        );

        let track = frames[&ids["session-context-bar-track"]];
        let fill = frames[&ids["session-context-bar-fill"]];
        assert_eq!(
            track.size.height.0,
            morino_ui_kit::style::dimension::COMPOSER_CONTEXT_BAR
        );
        let ratio = fill.size.width.0 / track.size.width.0;
        assert!(
            (ratio - 0.21).abs() < 0.01,
            "fill tracks the used fraction: track={track:?}, fill={fill:?}"
        );
        assert!(
            fill.size.width.0 <= track.size.width.0 + 0.5,
            "fill never exceeds its track"
        );
    }
}
