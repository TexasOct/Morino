//! Compact context-window readout; cumulative consumption never fills the ring.
use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_theme::style::{
    self, ColorRole, ModernStyled, dimension, space, typography, weight,
};

use super::{Translations, tr};
use crate::{
    reading::context_usage::{ContextUsage, TokenBreakdown},
    reading::row::SessionRow,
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
    let popup = octarium_ui_theme::occlusion::Popup::new();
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
        .on_open_change(move |event: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::OpenChange(open, _) = event {
                changed.open_change(*open);
            }
        })
        .on_open(move || opened.opened())
        .on_close(move || closed.closed())
        .on_cancel(move || canceled.canceled())
        .on_position(move |event: &nsh_base::PopoverEvent| {
            if let nsh_base::PopoverEvent::Position(_, bounds, _) = event {
                placed.set_bounds(bounds);
            }
        })
        .trigger(
            style::round_icon_button()
                .accessibility_label(move || Some(context_label(copy, usage.get()).into()))
                .test_id("session-context-meter")
                .child(
                    view()
                        .opacity(move || {
                            if focused.get() {
                                1.0
                            } else {
                                style::surface::COMPOSER_INACTIVE_INK
                            }
                        })
                        .child(style::progress_ring(
                            ratio,
                            dimension::COMPOSER_CONTEXT_METER,
                            || ColorRole::Accent,
                        )),
                ),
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
        .w(px(dimension::COMPOSER_CONTEXT_TOOLTIP))
        .gap(px(space::XS))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::SM))
                .child(
                    text(move || tr(copy, MessageId::SessionContextTitle, &[]))
                        .modern_type(typography::COMPOSER_PICKER)
                        .font_weight(weight::EMPHASIS)
                        .text_color(style::color(ColorRole::Text)),
                )
                .child(view().flex_1())
                .child(when(
                    move || ratio_text().is_some(),
                    move || {
                        text(move || ratio_text().unwrap_or_default())
                            .modern_type(typography::COMPOSER_PICKER)
                            .tabular_nums()
                            .font_weight(weight::EMPHASIS)
                            .text_color(move || style::color(status_color(ratio())))
                    },
                )),
        )
        .child(when(has_window, move || {
            octarium_ui_component::surface::progress_bar(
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
                    MessageId::SessionContextUsedLabel,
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
                    MessageId::SessionContextWindowLabel,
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
                    MessageId::SessionContextRemainingLabel,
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
                    .modern_type(typography::COMPOSER_HINT)
                    .text_color(style::color(ColorRole::Muted))
            },
        ))
        .child(when(has_counters, move || {
            view()
                .flex_col()
                .gap(px(space::XS))
                .pt(px(space::SM))
                .border_t(px(dimension::BORDER))
                .border_color(style::color(ColorRole::SoftBorder))
                .child(
                    view()
                        .flex_row()
                        .gap(px(space::SM))
                        .child(stat(
                            copy,
                            MessageId::SessionTokenUsageLatestLabel,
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
                            MessageId::SessionTokenUsageTotalLabel,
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

type BreakdownField = (MessageId, fn(&TokenBreakdown) -> u64);

const BREAKDOWN_FIELDS: &[BreakdownField] = &[
    (MessageId::SessionTokenUsageInputLabel, |b| b.input),
    (MessageId::SessionTokenUsageCachedLabel, |b| b.cached_input),
    (MessageId::SessionTokenUsageCacheWriteLabel, |b| {
        b.cache_write_input
    }),
    (MessageId::SessionTokenUsageOutputLabel, |b| b.output),
    (MessageId::SessionTokenUsageReasoningLabel, |b| {
        b.reasoning_output
    }),
];

fn has_breakdown(breakdown: &TokenBreakdown) -> bool {
    BREAKDOWN_FIELDS
        .iter()
        .any(|(_, field)| field(breakdown) > 0)
}

fn stat(
    copy: Translations,
    label: MessageId,
    value: impl Fn() -> String + 'static,
    tone: impl Fn() -> style::RoleColor + 'static,
) -> impl IntoElement {
    let column = view().flex_col().flex_1().min_w(px(0.0));
    let column = match label {
        MessageId::SessionContextRemainingLabel => column.items_end(),
        MessageId::SessionContextWindowLabel => column.items_center(),
        _ => column.items_start(),
    };
    column
        .gap(px(space::XXS))
        .child(
            text(move || tr(copy, label, &[]))
                .modern_type(typography::COMPOSER_HINT)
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
    label: MessageId,
    value: impl Fn() -> String + 'static,
) -> impl IntoElement {
    octarium_ui_component::badge::chip(octarium_ui_component::badge::BadgeTone::Neutral)
        .gap(px(space::XXS))
        .bg(style::color(ColorRole::Inset))
        .border(px(0.0))
        .child(
            text(move || tr(copy, label, &[]))
                .modern_type(typography::COMPOSER_HINT)
                .text_color(style::color(ColorRole::Muted)),
        )
        .child(
            text(value)
                .modern_type(typography::PICKER_DETAIL)
                .font_weight(weight::MEDIUM)
                .text_color(style::color(ColorRole::Body)),
        )
}

fn context_detail_text(copy: Translations, usage: Option<ContextUsage>) -> String {
    match usage.and_then(|usage| Some((usage.used?, usage.window))) {
        Some((used, Some(window))) => tr(
            copy,
            MessageId::SessionContextDetail,
            &[
                ("used", UiValue::Text(compact_tokens(used))),
                ("window", UiValue::Text(compact_tokens(window))),
            ],
        ),
        Some((used, None)) => tr(
            copy,
            MessageId::SessionContextUsedOnly,
            &[("used", UiValue::Text(compact_tokens(used)))],
        ),
        None => tr(copy, MessageId::SessionContextUnavailable, &[]),
    }
}

fn context_label(copy: Translations, usage: Option<ContextUsage>) -> String {
    match usage.and_then(|usage| Some((usage.used?, usage.window))) {
        Some((used, Some(window))) => tr(
            copy,
            MessageId::SessionContextObserved,
            &[
                ("used", UiValue::Text(compact_tokens(used))),
                ("window", UiValue::Text(compact_tokens(window))),
            ],
        ),
        Some((used, None)) => tr(
            copy,
            MessageId::SessionContextUsedOnly,
            &[("used", UiValue::Text(compact_tokens(used)))],
        ),
        None => tr(copy, MessageId::SessionContextUnavailable, &[]),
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
mod tests;
