//! Quiet activity disclosures share one native press/AX owner. Reading children
//! remain mounted independently of the group's expanded state.
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use nsh_core::prelude::*;
use octarium_domain::ActivityState;
use octarium_i18n::{
    format::SystemTimeZone,
    message::{MessageId, UiValue},
};
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space, typography};

use super::{Disclosures, ViewCopy};
use crate::{
    rows::{ActivityVisual, RowId, TranscriptRow, find_row},
    style::{
        dimension::{
            ACTIVITY_ICON, TOOL_ROW_GAP, TOOL_ROW_INSET_X, TOOL_ROW_INSET_Y, TOOL_ROW_MIN,
        },
        shape::{MOBILE_TOOL_GROUP, TOOL_GROUP},
        surface::TOOL_HOVER,
        typography::{TOOL, TOOL_COMMAND, TOOL_META},
    },
};

pub(super) mod activity;

pub(super) fn has_header(row: &TranscriptRow) -> bool {
    !row.title.is_empty() || !row.status.is_empty() || row.work_started_at.is_some()
}

pub(super) fn can_disclose(row: &TranscriptRow) -> bool {
    row.group || row.disclosure || row.expandable
}

pub(super) fn toggle_current(rows: &[TranscriptRow], id: RowId, states: &mut HashMap<RowId, bool>) {
    // Revalidate the live capability as well as its source identity. A queued
    // press cannot reopen a retired or no-longer-disclosable row.
    if find_row(rows, id).is_some_and(can_disclose) {
        let open = states.entry(id).or_insert(false);
        *open = !*open;
    }
}

pub(super) fn disclosure_state(open: bool) -> AccessibilityState {
    AccessibilityState {
        expanded: Some(open),
        ..Default::default()
    }
}

pub(super) fn accessible_facts(row: &TranscriptRow) -> String {
    // Explicit AX labels replace native child discovery. Preserve every visible
    // fact on the same disclosure host, including grouped operation counts.
    let mut facts = [
        row.title.as_str(),
        row.summary.as_str(),
        row.status.as_str(),
        activity::visible_activity_status(row),
    ]
    .into_iter()
    .filter(|value| !value.is_empty())
    .map(str::to_owned)
    .collect::<Vec<_>>();
    if row.activity_visual == ActivityVisual::Tool
        && let Some(time) = row
            .sent_at
            .and_then(|sent_at| sent_at.local_hhmm(&SystemTimeZone))
    {
        facts.push(time);
    }
    if let Some(elapsed) = row.execution_duration {
        facts.push(crate::work_time::duration_text(elapsed));
    }
    facts.join(" · ")
}

pub(super) fn activity_icon(open: bool, hovered: bool) -> &'static str {
    match (open, hovered) {
        (true, _) => "chevron-down",
        (false, true) => "chevron-right",
        (false, false) => "list",
    }
}

pub(super) fn visual_icon(visual: ActivityVisual, open: bool, hovered: bool) -> &'static str {
    if open || hovered {
        return activity_icon(open, hovered);
    }
    match visual {
        ActivityVisual::Thinking => "brain",
        ActivityVisual::Tool => "wrench",
        ActivityVisual::Code => "code",
        ActivityVisual::Group => "layers",
        ActivityVisual::Other | ActivityVisual::Notice | ActivityVisual::DiagnosticReport => "list",
    }
}

pub(super) fn header(
    row: ReadSignal<TranscriptRow>,
    disclosures: Disclosures,
    current: Memo<Arc<Vec<TranscriptRow>>>,
    open: Memo<bool>,
    disclosable: Memo<bool>,
    grouped: Memo<bool>,
    copy: ViewCopy,
) -> AnyElement {
    let id = row.get_untracked().id;
    let hovered = signal(false);
    let group = computed(move || row.with(|row| row.group));
    let grouped_child = computed(move || !group.get() && grouped.get());
    let running = computed(move || {
        row.with(|row| {
            matches!(
                row.activity_visual,
                ActivityVisual::Tool | ActivityVisual::Group
            ) && row.activity_state == Some(ActivityState::Running)
        })
    });
    let thinking =
        computed(move || row.with(|row| row.activity_visual == ActivityVisual::Thinking));
    let notice = computed(move || {
        row.with(|row| row.activity_visual == ActivityVisual::Notice && row.alert.is_none())
    });
    let alert = computed(move || row.with(|row| row.alert));
    let icon = computed(move || {
        row.with(|row| match row.alert {
            // A folded notice keeps its tone icon until the pointer offers the
            // disclosure affordance; opening shows the chevron instead.
            Some(level) if !open.get() && !hovered.get() => level.icon(),
            _ if row.command_group && !open.get() && !hovered.get() => "square-terminal",
            _ => visual_icon(row.activity_visual, open.get(), hovered.get()),
        })
    });
    view()
        .flex_col()
        .min_w(px(0.0))
        .w_full()
        .style_when(move || row.with(|row| row.work_footer), |s| s.w(auto()))
        .style_when(move || !row.with(has_header), |s| s.hidden())
        .child(
            when(disclosable, move || {
                // `row` already owns all five shared feedback skins. A single View
                // carries press, focus, label and expanded (ButtonElement does not
                // expose expanded in NSH 0.4). No selected-as-expanded substitute.
                style::row()
                    .role(AccessibilityRole::Button)
                    .accessible(true)
                    .h(auto())
                    .min_h(px(TOOL_ROW_MIN))
                    .px(px(TOOL_ROW_INSET_X))
                    .py(px(TOOL_ROW_INSET_Y))
                    .gap(px(TOOL_ROW_GAP))
                    .adaptive_rounded(TOOL_GROUP, MOBILE_TOOL_GROUP)
                    .style_when(
                        move || group.get() && hovered.get(),
                        |s| s.bg(style::neutral(TOOL_HOVER)),
                    )
                    .style_when(move || group.get(), |s| s.gap(px(space::SM)))
                    .style_when(
                        move || group.get() && !open.get(),
                        |s| s.min_h(px(28.0)).py(px(space::XS)),
                    )
                    .modern_type(TOOL)
                    .style_when(
                        move || grouped_child.get() && !open.get(),
                        |s| {
                            s.min_h(px(26.0))
                                .px(px(space::XS))
                                .py(px(3.0))
                                .gap(px(space::SM))
                        },
                    )
                    .style_when(style::is_touch_layout, |s| {
                        s.min_h(|| px(style::mobile_touch_target()))
                            .px(px(space::SM + 2.0))
                            .py(px(6.0))
                            .gap(px(space::SM))
                            .modern_type(typography::MOBILE_SEGMENT)
                    })
                    .style_when(
                        move || style::is_touch_layout() && grouped_child.get() && !open.get(),
                        |s| {
                            s.min_h(px(36.0))
                                .px(px(space::SM - 2.0))
                                .py(px(space::XS))
                                .gap(px(space::MOBILE_INLINE_GAP + 2.0))
                        },
                    )
                    .style_when(
                        move || {
                            disclosable.get()
                                && !open.get()
                                && !hovered.get()
                                && !group.get()
                                && !grouped_child.get()
                                && !row.with(|row| row.work_footer)
                        },
                        |s| s.bg(style::surface_fill(style::SurfaceRole::ToolGroup)),
                    )
                    .text_color(move || {
                        style::color(if running.get() {
                            ColorRole::Accent
                        } else if open.get() || hovered.get() || alert.get().is_some() {
                            ColorRole::Body
                        } else if grouped_child.get() && thinking.get() {
                            ColorRole::Quiet
                        } else {
                            ColorRole::Muted
                        })
                    })
                    .accessibility_state(move || disclosure_state(open.get()))
                    .optional_label(move || {
                        Some(
                            copy.with(|i18n| {
                                i18n.borrow_mut().tr(
                                    if open.get() {
                                        MessageId::SessionCollapseDetails
                                    } else {
                                        MessageId::SessionExpandDetails
                                    },
                                    &[("title", UiValue::Text(row.with(accessible_facts)))],
                                )
                            })
                            .into(),
                        )
                    })
                    .on_mouse_enter(move |_: &MouseEvent| {
                        hovered.set(true);
                    })
                    .on_mouse_leave(move |_: &MouseEvent| {
                        hovered.set(false);
                    })
                    .on_press(move || {
                        current.with_untracked(|rows| {
                            disclosures.update(|states| toggle_current(rows, id, states));
                        });
                    })
                    .child(
                        view()
                            .flex_none()
                            .w(px(ACTIVITY_ICON))
                            .h(px(ACTIVITY_ICON))
                            .style_when(
                                move || running.get() && style::animations_active(),
                                |s| s.animate_pulse(),
                            )
                            .text_color(move || {
                                style::color(if running.get() {
                                    ColorRole::Accent
                                } else if let Some(level) = alert.get() {
                                    level.color()
                                } else if row.with(|row| row.error && !row.group) {
                                    ColorRole::Danger
                                } else if thinking.get() && !grouped_child.get() {
                                    ColorRole::Muted
                                } else {
                                    ColorRole::Quiet
                                })
                            })
                            .child(each(
                                move || vec![icon.get()],
                                |name| *name,
                                move |name, _| {
                                    style::adaptive_icon(
                                        name.get_untracked(),
                                        dimension::DISCLOSURE_ICON,
                                        dimension::MOBILE_ICON_SM,
                                    )
                                    .accessibility_elements_hidden(true)
                                },
                            )),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(space::XS))
                            .style_when(
                                move || notice.get(),
                                |s| s.flex_col().items_start().gap(px(space::XXS)),
                            )
                            .child(when(
                                move || {
                                    !(alert.get().is_some()
                                        && row.with(|row| !row.summary.is_empty()))
                                },
                                move || {
                                    text(move || row.with(|row| row.title.clone()))
                                        .min_w(px(0.0))
                                        .flex_shrink(1.0)
                                        .style_when(move || notice.get(), |s| s.w_full())
                                        .style_when(move || group.get(), |s| s.flex_1())
                                        .style_when(move || !group.get(), |s| s.truncate())
                                },
                            ))
                            .child(when(
                                move || !group.get() && row.with(|row| !row.summary.is_empty()),
                                move || {
                                    text(move || row.with(|row| row.summary.clone()))
                                        .modern_type(TOOL_COMMAND)
                                        .font_family("monospace")
                                        .style_when(
                                            move || thinking.get() || notice.get(),
                                            |s| {
                                                s.font_family("system-ui")
                                                    .modern_type(TOOL)
                                                    .text_color(style::color(ColorRole::Quiet))
                                            },
                                        )
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .style_when(
                                            move || notice.get(),
                                            |s| s.flex_none().w_full(),
                                        )
                                },
                            ))
                            .child(when(
                                move || row.with(|row| row.repeat_count > 1),
                                move || {
                                    text(move || format!("×{}", row.with(|row| row.repeat_count)))
                                        .modern_type(TOOL_META)
                                        .text_color(style::color(ColorRole::Muted))
                                        .flex_none()
                                        .tabular_nums()
                                },
                            )),
                    )
                    .child(activity::metadata(row, open, grouped))
            })
            .otherwise(move || {
                if row.with(|r| r.status_only) {
                    return view()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .min_w(px(0.0))
                        .modern_type(typography::UI)
                        .min_h(px(TOOL_ROW_MIN))
                        .px(px(TOOL_ROW_INSET_X))
                        .py(px(TOOL_ROW_INSET_Y))
                        .gap(px(TOOL_ROW_GAP))
                        .adaptive_rounded(TOOL_GROUP, MOBILE_TOOL_GROUP)
                        .bg(style::surface_fill(style::SurfaceRole::ToolGroup))
                        .text_color(style::color(ColorRole::Muted))
                        .child(
                            style::adaptive_icon(
                                "fold",
                                dimension::DISCLOSURE_ICON,
                                dimension::MOBILE_ICON_SM,
                            )
                            .accessibility_elements_hidden(true),
                        )
                        .child(
                            text(move || row.with(|r| r.title.clone()))
                                .flex_1()
                                .truncate(),
                        )
                        .child(text(move || row.with(|r| r.status.clone())).modern_type(TOOL_META))
                        .into_element();
                }
                // Notices remain readable without inventing an action. Only an
                // actual start instant authorizes the running indicator.
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(space::XS))
                    .child(when(
                        move || {
                            row.with(|row| !row.title.is_empty() && row.work_started_at.is_none())
                        },
                        move || {
                            text(move || row.with(|row| row.title.clone()))
                                .modern_secondary()
                                .style_when(
                                    move || row.with(|row| row.compact_info),
                                    |s| s.px(px(space::SM)).py(px(space::XS)),
                                )
                        },
                    ))
                    .child(each(
                        move || row.with(|row| row.work_started_at.into_iter().collect::<Vec<_>>()),
                        // Wire elapsed milliseconds reconstruct a slightly different
                        // local Instant on each decode. It is a clock sample, not
                        // an identity: keep this run's owner until Some becomes None
                        // (or the containing source row retires).
                        |_| (),
                        move |started, _| working(started.get_untracked(), copy),
                    ))
                    .child(when(
                        move || row.with(|row| !row.status.is_empty()),
                        move || {
                            text(move || row.with(|row| row.status.clone()))
                                .modern_type(TOOL_META)
                                .text_color(move || {
                                    style::color(if row.with(|row| row.error) {
                                        ColorRole::Danger
                                    } else {
                                        ColorRole::Muted
                                    })
                                })
                        },
                    ))
                    .into_element()
            }),
        )
        .into_element()
}

fn working(started: Instant, copy: ViewCopy) -> impl IntoElement {
    let whole_seconds = move || {
        nsh_core::time::now()
            .saturating_duration_since(started)
            .as_secs()
    };
    let elapsed = signal(whole_seconds());
    // Sample on the existing cadence so a reconstructed fractional start
    // doesn't delay a visible second boundary. Publish only changed seconds.
    // Late wakes catch up from monotonic time; they never count missed ticks.
    let _clock = set_interval(Duration::from_millis(100), move || {
        let seconds = whole_seconds();
        if elapsed.get_untracked() != seconds {
            elapsed.set(seconds);
        }
    });
    view()
        .flex_row()
        .items_center()
        .w(auto())
        .px(px(space::MD))
        .py(px(space::XS))
        .gap(px(space::SM))
        .rounded_full()
        .bg(move || style::color(ColorRole::Accent).opacity(0.10))
        .border(px(dimension::BORDER))
        .border_color(move || style::color(ColorRole::Accent).opacity(0.20))
        .modern_type(TOOL_META)
        .text_color(style::color(ColorRole::Accent))
        .child(style::wave_dots(4.0, 14.0, || true).accessibility_elements_hidden(true))
        .child(text(move || {
            copy.with(|i18n| i18n.borrow_mut().tr(MessageId::SessionWorking, &[]))
        }))
        .child(text(move || crate::work_time::whole_duration_text(elapsed.get())).tabular_nums())
}
