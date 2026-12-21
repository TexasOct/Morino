//! Trailing factual metadata: diagnostics/count, elapsed duration, then outcome.
use nsh_core::prelude::*;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space, typography};

use crate::{
    domain::ActivityState,
    rows::{ActivityVisual, TranscriptRow},
};

pub(in crate::view) fn outcome(row: &TranscriptRow) -> Option<(&'static str, ColorRole)> {
    use ActivityState::*;
    if !matches!(
        row.activity_visual,
        ActivityVisual::Tool | ActivityVisual::Thinking
    ) {
        return None;
    }
    if matches!(
        row.activity_state,
        Some(ActivityState::Queued | ActivityState::Running | ActivityState::WaitingForInput)
    ) {
        return None;
    }
    if row.error {
        return Some(("circle-x", ColorRole::Danger));
    }
    match row.activity_state? {
        Succeeded => Some(("circle-check", ColorRole::Success)),
        Failed => Some(("circle-x", ColorRole::Danger)),
        Cancelled => Some(("ban", ColorRole::Muted)),
        Interrupted => Some(("circle-minus", ColorRole::Warning)),
        Queued | Running | WaitingForInput => None,
    }
}

pub(in crate::view) fn visible_status(row: &TranscriptRow) -> &str {
    if row.status_is_activity
        && matches!(
            row.activity_visual,
            ActivityVisual::Tool | ActivityVisual::Thinking
        )
        && matches!(
            row.activity_state,
            Some(ActivityState::Running | ActivityState::Succeeded | ActivityState::Failed)
        )
    {
        ""
    } else {
        &row.status
    }
}

pub(super) fn visible_activity_status(row: &TranscriptRow) -> &str {
    if row.activity_visual == ActivityVisual::Group
        && !matches!(
            row.activity_state,
            Some(ActivityState::Queued | ActivityState::Running | ActivityState::WaitingForInput)
        )
    {
        ""
    } else {
        &row.activity_status
    }
}

pub(super) fn metadata(
    row: ReadSignal<TranscriptRow>,
    open: Memo<bool>,
    grouped: Memo<bool>,
) -> AnyElement {
    // Group activity is expressed by the leading disclosure. Show the
    // aggregate count only when expanded; the folded summary has item counts.
    let tool_running = computed(move || {
        row.with(|row| {
            matches!(
                row.activity_visual,
                ActivityVisual::Tool | ActivityVisual::Thinking
            ) && row.activity_state == Some(ActivityState::Running)
        })
    });
    view()
        .flex_row()
        .items_center()
        .flex_none()
        .gap(px(space::XS))
        .modern_type(typography::TOOL_META)
        .text_color(move || {
            style::color(
                if row.with(|row| row.error && row.activity_visual != ActivityVisual::Group) {
                    ColorRole::Danger
                } else {
                    ColorRole::Quiet
                },
            )
        })
        .child(when(
            move || {
                row.with(|row| row.activity_visual == ActivityVisual::Tool && row.sent_at.is_some())
            },
            move || {
                text(move || {
                    row.with(|row| {
                        row.sent_at
                            .and_then(|sent_at| {
                                sent_at.local_hhmm(&octarium_i18n::format::SystemTimeZone)
                            })
                            .unwrap_or_default()
                    })
                })
                .tabular_nums()
            },
        ))
        .child(when(
            move || row.with(|row| row.group && row.error_count > 0),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .gap(px(space::XXS))
                    .text_color(style::color(ColorRole::Danger))
                    .child(
                        style::icon("circle-x")
                            .w(px(dimension::DISCLOSURE_ICON))
                            .h(px(dimension::DISCLOSURE_ICON))
                            .accessibility_elements_hidden(true),
                    )
                    .child(text(move || row.with(|row| row.error_count.to_string())).tabular_nums())
            },
        ))
        .child(when(
            move || row.with(|row| !visible_status(row).is_empty() && !(row.group && !open.get())),
            move || text(move || row.with(|row| visible_status(row).to_owned())),
        ))
        .child(when(
            move || {
                row.with(|row| {
                    !visible_activity_status(row).is_empty()
                        && !(row.activity_visual == ActivityVisual::Group
                            && row.activity_state == Some(ActivityState::Running))
                        && !(row.activity_state == Some(ActivityState::Succeeded) && !row.error)
                })
            },
            move || text(move || row.with(|row| visible_activity_status(row).to_owned())),
        ))
        .child(when(
            move || {
                row.with(|row| {
                    matches!(
                        row.activity_visual,
                        ActivityVisual::Tool | ActivityVisual::Thinking
                    ) && (row.execution_duration.is_some()
                        || row.activity_state == Some(ActivityState::Running))
                })
            },
            move || {
                text(move || {
                    row.with(|row| {
                        row.execution_duration
                            .map(crate::work_time::duration_text)
                            .unwrap_or_default()
                    })
                })
                .min_w(px(dimension::TOOL_DURATION_MIN))
                .text_right()
                .tabular_nums()
            },
        ))
        .child(
            // This fixed slot survives Running -> terminal updates. Native
            // animation is removed on settlement and on live reduced-motion changes.
            view()
                .w(px(dimension::ACTIVITY_ICON))
                .h(px(dimension::ACTIVITY_ICON))
                .flex_none()
                .items_center()
                .justify_center()
                .child(when(
                    move || tool_running.get(),
                    move || {
                        style::wave_dots(3.2, 12.0, move || tool_running.get())
                            .accessibility_elements_hidden(true)
                    },
                ))
                .child(each(
                    move || {
                        let is_grouped = grouped.get();
                        row.with(|row| {
                            if is_grouped
                                && row.activity_visual == ActivityVisual::Thinking
                                && !row.error
                                && row.activity_state == Some(ActivityState::Succeeded)
                            {
                                return Vec::new();
                            }
                            outcome(row)
                                .map(|(name, _)| name)
                                .into_iter()
                                .collect::<Vec<_>>()
                        })
                    },
                    |name| *name,
                    move |name, _| {
                        style::icon(name.get_untracked())
                            .w(px(dimension::TOOL_ICON))
                            .h(px(dimension::TOOL_ICON))
                            .text_color(move || {
                                style::color(row.with(|row| {
                                    outcome(row).map_or(ColorRole::Quiet, |(_, color)| color)
                                }))
                            })
                            .accessibility_elements_hidden(true)
                    },
                ))
                .style_when(
                    move || {
                        row.with(|row| {
                            !matches!(
                                row.activity_visual,
                                ActivityVisual::Tool | ActivityVisual::Thinking
                            )
                        })
                    },
                    |s| s.hidden(),
                ),
        )
        .into_element()
}
