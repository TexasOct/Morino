//! Compact authoritative queue stack. Keys/receipts and commands stay worker-owned.
use std::cell::RefCell;

use crate::message::style::dimension::USER_MESSAGE_METADATA_HEIGHT;
use morino_api::{SessionKey, commands::QueueItemAction, identity::QueueItemId};
use morino_domain::session::queue::QueuePauseReason;
use morino_plugin_sdk::i18n::message::UiText;
use morino_ui_kit::{
    self as ui_kit,
    button::{ButtonSize, ButtonTone, button},
    design::FeedbackLevel,
    input::{text_field, yield_keyboard_on_focus},
    style::{
        self, ColorRole, ModernStyled, dimension,
        shape::{CONTROL, MOBILE_CARD},
        space, typography, weight,
    },
    surface::spinner,
};
use nsh_base::ButtonElement;
use nsh_core::element::reactive::{LinkedSignal, linked_signal};
use nsh_core::prelude::*;

use super::{ComposerFeedback, Translations, tr};
use crate::{
    composer::state::Composer,
    controller::{QueueCard, StopTarget},
    reading::row::SessionRow,
    style::{
        dimension::{
            COMPOSER_NARROW_COMPACT, COMPOSER_PICKER_ICON, COMPOSER_TOOLBAR_INSET_X, QUEUE_MAX,
        },
        shape::SHELF_CARD,
        typography::{COMPOSER_HINT, COMPOSER_PICKER},
    },
};

#[derive(Clone, PartialEq)]
struct Capture {
    target: Option<StopTarget>,
    card: QueueCard,
    steering: bool,
    row_count: usize,
    ordinal: usize,
    mutating: bool,
}

fn pause_message(reason: Option<QueuePauseReason>) -> crate::i18n::SessionsMessage {
    match reason {
        Some(QueuePauseReason::TurnFailed) => {
            crate::i18n::SessionsMessage::SessionQueuePausedFailed
        }
        Some(QueuePauseReason::SettingsChanged) => {
            crate::i18n::SessionsMessage::SessionQueuePausedSettingsChanged
        }
        Some(QueuePauseReason::Cancelled) => {
            crate::i18n::SessionsMessage::SessionQueuePausedCancelled
        }
        Some(QueuePauseReason::InputRefused) => {
            crate::i18n::SessionsMessage::SessionQueuePausedRefused
        }
        Some(QueuePauseReason::Stopped) => crate::i18n::SessionsMessage::SessionQueuePausedStopped,
        None => crate::i18n::SessionsMessage::SessionQueuePaused,
    }
}

fn viewport_height(available: f32) -> f32 {
    if !available.is_finite() || available <= 0.0 {
        return 0.0;
    }
    // Three natural bars on a roomy pane, internal scroll beyond that. Short
    // panes spend at most 18% on queue previews, not a fourth large card.
    (available * 0.18)
        .min(QUEUE_MAX)
        .min((dimension::CONTROL_HEIGHT + space::XS) * 3.0)
}
type Notice = (UiText, FeedbackLevel);

fn diagnostics(row: &SessionRow) -> Vec<Notice> {
    let mut result = Vec::new();
    // Pending/applied receipts are ordinary delivery progress, not feedback.
    // Pause state is rendered inline inside the queue card with actionable
    // Resume/Clear controls, so it never double-fires a toast.
    let queue_level = match &row.queue.status {
        UiText::Plugin {
            plugin: "sessions",
            key,
            ..
        } if *key == crate::i18n::SessionsMessage::SessionQueueRefused.key() => {
            Some(FeedbackLevel::Error)
        }
        UiText::Plugin {
            plugin: "sessions",
            key,
            ..
        } if *key == crate::i18n::SessionsMessage::SessionQueueUnknown.key()
            || *key == crate::i18n::SessionsMessage::SessionQueueMalformed.key() =>
        {
            Some(FeedbackLevel::Warning)
        }
        _ => None,
    };
    if let Some(level) = queue_level {
        result.push((row.queue.status.clone(), level));
    }
    if !row.recovery_status.is_empty() {
        result.push((UiText::verbatim(&row.recovery_status), FeedbackLevel::Info));
    }
    result.extend(row.stop.feedback.iter().cloned());
    if let Some(text) = &row.permission_timeout {
        result.push((UiText::verbatim(text), FeedbackLevel::Info));
    }
    result
}

pub(super) fn status(
    state: Composer,
    available_height: Signal<f32>,
    copy: Translations,
) -> impl IntoElement {
    let current = state.current();
    let active_key = computed(move || current.get().map(|row| row.key.clone()));
    let editing: LinkedSignal<Option<(QueueItemId, String)>> = linked_signal(move || {
        active_key.get();
        None
    });
    let expanded: LinkedSignal<Option<QueueItemId>> = linked_signal(move || {
        active_key.get();
        None
    });
    let composing_edit: LinkedSignal<bool> = linked_signal(move || {
        active_key.get();
        false
    });
    let rows = computed(move || {
        current
            .get()
            .map(|row| {
                let row_count = row.queue.cards.len();
                row.queue
                    .cards
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(i, card)| {
                        let mutating = row
                            .queue
                            .mutating_item
                            .as_ref()
                            .is_some_and(|id| id == &card.item);
                        Capture {
                            target: row.queue.target.clone(),
                            card,
                            steering: row.queue.steering,
                            row_count,
                            ordinal: i + 1,
                            mutating,
                        }
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    let single = computed(move || rows.with(Vec::len) == 1);
    let paused = computed(move || current.get().is_some_and(|row| row.queue.paused));
    let pause_reason = computed(move || current.get().and_then(|row| row.queue.pause_reason));
    let resumable = computed(move || current.get().is_some_and(|row| row.queue.resumable));
    let clearable = computed(move || current.get().is_some_and(|row| row.queue.clearable));
    let head_target = computed(move || {
        current.get().and_then(|row| {
            let target = row.queue.target.clone()?;
            let head = row.queue.cards.first()?.item.clone();
            Some((target, head))
        })
    });
    let notify = use_context::<ComposerFeedback>();
    let last: RefCell<Option<(SessionKey, Vec<Notice>)>> = RefCell::new(None);
    effect(move || {
        let next = current
            .get()
            .map(|row| (row.key.clone(), diagnostics(&row)));
        if *last.borrow() == next {
            return;
        }
        if let (Some((key, notices)), Some(notify)) = (&next, &notify) {
            for notice in notices {
                let (message, level) = notice;
                if message.is_empty() {
                    continue;
                }
                let known = last
                    .borrow()
                    .as_ref()
                    .is_some_and(|(previous, old)| previous == key && old.contains(notice));
                if !known {
                    (notify.0)(message.clone(), *level);
                }
            }
        }
        *last.borrow_mut() = next;
    });

    let resume_state = state.clone();
    let clear_banner_state = state.clone();
    let render = state;

    let clear_button = move |clear_state: Composer, test_id: &'static str| {
        let gate = clear_state.clone();
        let avail_gate = clear_state.clone();
        let on_press_state = clear_state;
        button(ButtonTone::Ghost, ButtonSize::Compact)
            .test_id(test_id)
            .flex_none()
            .h(px(22.0))
            .min_h(px(22.0))
            .style_when(style::is_touch_layout, |s| {
                s.min_w(|| px(style::mobile_touch_target()))
                    .h(|| px(style::mobile_touch_target()))
                    .min_h(|| px(style::mobile_touch_target()))
            })
            .px(px(space::XS))
            .gap(px(space::XXS))
            .accessibility_label(move || {
                Some(
                    tr(
                        copy,
                        crate::i18n::SessionsMessage::SessionQueueClearAccessibility,
                        &[],
                    )
                    .into(),
                )
            })
            .disabled_style(move |s| {
                let avail_gate = avail_gate.clone();
                s.opacity(move || {
                    let unavailable = avail_gate
                        .current()
                        .get()
                        .and_then(|row| row.queue.target.clone())
                        .is_none_or(|target| avail_gate.clear_queue_unavailable(&target));
                    style::availability_opacity(unavailable, 1.0)
                })
            })
            .disabled(move || {
                gate.current()
                    .get()
                    .and_then(|row| row.queue.target.clone())
                    .is_none_or(|target| gate.clear_queue_disabled(&target))
            })
            .on_press(move || {
                if let Some(target) = on_press_state
                    .current()
                    .get_untracked()
                    .and_then(|row| row.queue.target.clone())
                {
                    on_press_state.clear_queue(target);
                }
            })
            .child(
                style::adaptive_icon("trash", dimension::COMPACT_ICON, dimension::MOBILE_ICON_SM)
                    .text_color(style::color(ColorRole::Muted))
                    .accessibility_elements_hidden(true),
            )
            .child(
                text(move || tr(copy, crate::i18n::SessionsMessage::SessionQueueClear, &[]))
                    .modern_type(COMPOSER_HINT)
                    .style_when(style::is_touch_layout, |s| {
                        s.modern_type(typography::MOBILE_META)
                    })
                    .text_color(style::color(ColorRole::Muted)),
            )
    };

    view()
        .test_id("session-queue-card")
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .flex_none()
        .gap(px(space::XS))
        .p(px(space::XS))
        .style_when(style::is_touch_layout, |s| {
            s.py(px(space::XXS)).gap(px(0.0))
        })
        .adaptive_rounded(SHELF_CARD, MOBILE_CARD)

        .bg(style::color(ColorRole::SelectedRow))
        .shadow(style::selected_row_shadows())
        .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
        .child(when(
            move || paused.get(),
            move || {
                let resume_gate = resume_state.clone();
                let resume_avail = resume_state.clone();
                let resume_run = resume_state.clone();
                view()
                    .test_id("session-queue-pause-banner")
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(space::SM))
                    .pl(px(space::SM))
                    .pr(px(COMPOSER_TOOLBAR_INSET_X + dimension::BORDER))
                    .py(px(space::XS))
                    .rounded(px(CONTROL))
                    .bg(style::tint(ColorRole::Warning, 0.12))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(space::XS + space::XXS))
                            .child(
                                style::adaptive_icon(
                                    "alert-circle",
                                    dimension::COMPACT_ICON,
                                    dimension::MOBILE_ICON_SM,
                                )
                                .flex_none()
                                .text_color(style::color(ColorRole::Warning))
                                .accessibility_elements_hidden(true),
                            )
                            .child(
                                text(move || tr(copy, pause_message(pause_reason.get()), &[]))
                                    .modern_type(COMPOSER_HINT)
                                    .style_when(style::is_touch_layout, |s| {
                                        s.modern_type(typography::MOBILE_META)
                                    })
                                    .text_color(style::color(ColorRole::Body))
                                    .min_w(px(0.0))
                                    .truncate(),
                            ),
                    )
                    .child(
                        view()
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .gap(px(space::XS))
                            .child(when(
                                move || resumable.get(),
                                move || {
                                    let resume_gate = resume_gate.clone();
                                    let resume_avail = resume_avail.clone();
                                    let resume_run = resume_run.clone();
                                    button(ButtonTone::Ghost, ButtonSize::Compact)
                                        .test_id("session-queue-resume")
                                        .flex_none()
                                        .h(px(22.0))
                                        .min_h(px(22.0))
                                        .style_when(style::is_touch_layout, |s| {
                                            s.min_w(|| px(style::mobile_touch_target()))
                                                .h(|| px(style::mobile_touch_target()))
                                                .min_h(|| px(style::mobile_touch_target()))
                                        })
                                        .px(px(space::SM))
                                        .gap(px(space::XXS))
                                        .accessibility_label(move || {
                                            Some(tr(copy, crate::i18n::SessionsMessage::SessionQueueResume, &[]).into())
                                        })
                                        .disabled_style(move |s| {
                                            let resume_avail = resume_avail.clone();
                                            s.opacity(move || {
                                                let unavailable = head_target
                                                    .get()
                                                    .is_none_or(|(target, head)| {
                                                        resume_avail.queue_unavailable(
                                                            &target,
                                                            &head,
                                                            &QueueItemAction::Resume,
                                                        )
                                                    });
                                                style::availability_opacity(unavailable, 1.0)
                                            })
                                        })
                                        .disabled(move || {
                                            head_target.get().is_none_or(|(target, head)| {
                                                resume_gate.queue_disabled(
                                                    &target,
                                                    &head,
                                                    &QueueItemAction::Resume,
                                                )
                                            })
                                        })
                                        .on_press(move || {
                                            if let Some((target, head)) =
                                                head_target.get_untracked()
                                            {
                                                resume_run.change_queue_item(
                                                    target,
                                                    head,
                                                    QueueItemAction::Resume,
                                                );
                                            }
                                        })
                                        .child(
                                            style::adaptive_icon(
                                                "play",
                                                dimension::COMPACT_ICON,
                                                dimension::MOBILE_ICON_SM,
                                            )
                                            .accessibility_elements_hidden(true),
                                        )
                                        .child(
                                            text(move || {
                                                tr(copy, crate::i18n::SessionsMessage::SessionQueueResume, &[])
                                            })
                                            .modern_type(COMPOSER_HINT)
                                            .style_when(style::is_touch_layout, |s| {
                                                s.modern_type(typography::MOBILE_META)
                                            })
                                            .font_weight(weight::MEDIUM),
                                        )
                                },
                            ))
                            .child(when(
                                move || clearable.get(),
                                {
                                    let clear_banner_state = clear_banner_state.clone();
                                    move || {
                                        clear_button(
                                            clear_banner_state.clone(),
                                            "session-queue-pause-clear",
                                        )
                                    }
                                },
                            )),
                    )
            },
        ))
        .child(
            scroll()
                // Keep the bounded native viewport and scrolling; only its
                // indicator is omitted from the compact draft/queue shelf.
                .scrollbar(false)
                .test_id("session-queue-viewport")
                .flex_none()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .max_h(move || px(viewport_height(available_height.get())))
                .child(
                    view()
                        .flex_col()
                        .w_full()
                        .min_w(px(0.0))
                        .gap(px(space::XXS))
                        .child(each(
                            move || rows.get(),
                            |capture| {
                                let item = &capture.card.item;
                                (
                                    item.lease().service.clone(),
                                    item.lease().session.clone(),
                                    item.lease().generation,
                                    item.sequence(),
                                    capture.target.as_ref().map(|t| t.incarnation),
                                )
                            },
                            move |capture, _| {
                                let initial = capture.get_untracked();
                                let row_id = initial.card.item.clone();
                                let row_id_edit = row_id.clone();
                                let row_id_expand = row_id.clone();
                                let row_id_toggle = row_id.clone();
                                let is_editing = computed(move || {
                                    editing
                                        .with(|slot| slot.as_ref().is_some_and(|(id, _)| id == &row_id_edit))
                                });
                                let is_expanded = computed(move || {
                                    expanded
                                        .with(|slot| slot.as_ref().is_some_and(|id| id == &row_id_expand))
                                });
                                let row_render = render.clone();
                                let save_render = render.clone();
                                let save_submit = render.clone();
                                let start_edit_capture = initial.clone();
                                let save_capture = initial.clone();
                                let submit_capture = initial.clone();
                                let row_id_save = row_id.clone();
                                let row_id_submit = row_id.clone();
                                let row_id_draft = row_id.clone();
                                let row_id_change = row_id.clone();
                                let row_id_save_disabled = row_id.clone();
                                let row_id_save_avail = row_id.clone();
                                let save_gate = render.clone();
                                let save_avail = render.clone();
                                let save_capture_disabled = initial.clone();
                                let save_capture_avail = initial.clone();

                                view()
                                    .flex_row()
                                    .items_center()
                                    .w_full()
                                    .min_w(px(0.0))
                                    .min_h(px(dimension::CONTROL_HEIGHT + space::XXS))
                                    .gap(px(space::XXS))
                                    // Keep the last action aligned with the composer's
                                    // toolbar trailing edge.
                                    .pl(px(space::SM))
                                    .pr(px(COMPOSER_TOOLBAR_INSET_X + dimension::BORDER))
                                    .rounded(px(CONTROL))
                                    .bg(AdaptiveColor::TRANSPARENT)
                                    .hover(|s| s.bg(style::color(ColorRole::Hover)))
                                    .test_id("session-queue-row")
                                    .child(when(
                                        move || single.get(),
                                        move || {
                                            view()
                                                .flex_none()
                                                .mr(px(space::XS))
                                                .tooltip(ui_kit::menu::tooltip(move || {
                                                    tr(copy, crate::i18n::SessionsMessage::SessionQueueTitle, &[])
                                                }))
                                                .child(style::adaptive_icon(
                                                    "clock", dimension::COMPACT_ICON, dimension::MOBILE_ICON_SM,
                                                ).text_color(style::color(ColorRole::Quiet)))
                                        },
                                    ))
                                    .child(
                                        text(move || capture.get().ordinal.to_string())
                                            .style_when(move || single.get(), |s| s.hidden())
                                            .modern_type(COMPOSER_HINT)
                                            .tabular_nums()
                                            .text_color(style::color(ColorRole::Quiet))
                                            .text_center()
                                            .w(px(space::LG))
                                            .mr(px(space::XS))
                                            .flex_none(),
                                    )
                                    .child(when(
                                        move || {
                                            matches!(
                                                capture.get().card.mode,
                                                morino_api::commands::PromptMode::Steer
                                            )
                                        },
                                        move || {
                                            view()
                                                .flex_none()
                                                .px(px(space::XS + space::XXS))
                                                .py(px(1.0))
                                                .mr(px(space::XS))
                                                .rounded_full()
                                                .bg(style::tint(ColorRole::Accent, 0.14))
                                                .child(
                                                    text(move || {
                                                        tr(copy, crate::i18n::SessionsMessage::SessionSteer, &[])
                                                    })
                                                    .modern_type(COMPOSER_HINT)
                                                    .text_color(style::color(ColorRole::Accent)),
                                                )
                                        },
                                    ))
                                    .child(when(
                                        move || !is_editing.get(),
                                        move || {
                                            let expand_label = move || {
                                                tr(
                                                    copy,
                                                    if is_expanded.get() {
                                                        crate::i18n::SessionsMessage::SessionQueueCollapse
                                                    } else {
                                                        crate::i18n::SessionsMessage::SessionQueueExpand
                                                    },
                                                    &[],
                                                )
                                            };
                                            let toggle_id = row_id_toggle.clone();
                                            let start_edit_capture = start_edit_capture.clone();
                                            let row_render = row_render.clone();
                                            let initial = initial.clone();
                                            let stacked = move || {
                                                style::is_touch_layout()
                                                    && !single.get()
                                                    && window().width.0 <= COMPOSER_NARROW_COMPACT
                                            };
                                            let summary = view()
                                                .flex_row()
                                                .items_center()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .gap(px(space::XXS))
                                                .style_when(stacked, |s| {
                                                    s.flex_none().w_full().min_w(percentage(1.0))
                                                })
                                                .child(
                                                    nsh_base::button()
                                                        .test_id("session-queue-summary")
                                                        .style_when(style::is_touch_layout, |s| {
                                                            s.min_h(|| px(style::mobile_touch_target()))
                                                        })
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .items_start()
                                                        .justify_center()
                                                        .accessibility_label(move || {
                                                            Some(format!(
                                                                "{} · {} · {}",
                                                                tr(copy, crate::i18n::SessionsMessage::SessionQueueTitle, &[]),
                                                                capture.get().card.text,
                                                                expand_label()
                                                            ).into())
                                                        })
                                                        .tooltip(ui_kit::menu::tooltip(
                                                            move || capture.get().card.text,
                                                        ))
                                                        .on_press(move || {
                                                            expanded.update(|slot| {
                                                                if slot.as_ref() == Some(&toggle_id)
                                                                {
                                                                    *slot = None;
                                                                } else {
                                                                    *slot = Some(toggle_id.clone());
                                                                }
                                                            });
                                                        })
                                                        .child(
                                                            text(move || capture.get().card.text)
                                                                .modern_type(
                                                                    COMPOSER_PICKER,
                                                                )
                                                                .text_color(style::color(
                                                                    ColorRole::Body,
                                                                ))
                                                                .w_full()
                                                                .min_w(px(0.0))
                                                                .style_when(
                                                                    move || !is_expanded.get(),
                                                                    |s| s.truncate(),
                                                                ),
                                                        ),
                                                )
                                                .child(when(
                                                    move || capture.get().card.image_count > 0,
                                                    move || {
                                                        view()
                                                            .flex_row()
                                                            .items_center()
                                                            .flex_none()
                                                            .gap(px(space::XXS))
                                                            .mr(px(space::XS))
                                                            .text_color(style::color(
                                                                ColorRole::Muted,
                                                            ))
                                                            .child(
                                                                style::icon("image")
                                                                    .w(px(
                                                                        COMPOSER_PICKER_ICON,
                                                                    ))
                                                                    .h(px(
                                                                        COMPOSER_PICKER_ICON,
                                                                    )),
                                                            )
                                                            .child(
                                                                text(move || {
                                                                    capture
                                                                        .get()
                                                                        .card
                                                                        .image_count
                                                                        .to_string()
                                                                })
                                                                .modern_type(typography::SECONDARY),
                                                            )
                                                    },
                                                ))
                                                .child(when(
                                                    move || capture.get().mutating,
                                                    move || {
                                                        view()
                                                            .flex_none()
                                                            .pr(px(space::XXS))
                                                            .text_color(style::color(
                                                                ColorRole::Accent,
                                                            ))
                                                            .child(spinner(12.0))
                                                    },
                                                ));
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .gap(px(space::XXS))
                                                .style_when(style::is_touch_layout, |s| s.gap(px(0.0)))
                                                .style_when(stacked, |s| s.flex_wrap().justify_end())
                                                .child(summary)
                                                .child(
                                                    action(
                                                        row_render.clone(),
                                                        initial.clone(),
                                                        QueueItemAction::SendNow,
                                                        crate::i18n::SessionsMessage::SessionQueueSteerNow,
                                                        copy,
                                                    )
                                                    .style_when(
                                                        move || {
                                                            let c = capture.get();
                                                            !c.steering || !c.card.send_now
                                                        },
                                                        |s| s.hidden(),
                                                    ),
                                                )
                                                .child(
                                                    action(
                                                        row_render.clone(),
                                                        initial.clone(),
                                                        QueueItemAction::MoveUp,
                                                        crate::i18n::SessionsMessage::SessionQueueMoveUp,
                                                        copy,
                                                    )
                                                    .style_when(
                                                        move || {
                                                            let c = capture.get();
                                                            c.row_count <= 1 || !c.card.can_move_up
                                                        },
                                                        |s| s.hidden(),
                                                    ),
                                                )
                                                .child(
                                                    action(
                                                        row_render.clone(),
                                                        initial.clone(),
                                                        QueueItemAction::MoveDown,
                                                        crate::i18n::SessionsMessage::SessionQueueMoveDown,
                                                        copy,
                                                    )
                                                    .style_when(
                                                        move || {
                                                            let c = capture.get();
                                                            c.row_count <= 1
                                                                || !c.card.can_move_down
                                                        },
                                                        |s| s.hidden(),
                                                    ),
                                                )
                                                .child(
                                                    view()
                                                        .flex_none()
                                                        .tooltip(ui_kit::menu::tooltip(
                                                            move || {
                                                                tr(
                                                                    copy,
                                                                    crate::i18n::SessionsMessage::SessionQueueEdit,
                                                                    &[],
                                                                )
                                                            },
                                                        ))
                                                        .child(
                                                            queue_icon("pencil", ColorRole::Muted)
                                                            .accessibility_label(move || {
                                                                Some(
                                                                    tr(
                                                                        copy,
                                                                        crate::i18n::SessionsMessage::SessionQueueEdit,
                                                                        &[],
                                                                    )
                                                                    .into(),
                                                                )
                                                            })
                                                            .disabled_style(move |s| {
                                                                s.opacity(move || {
                                                                    let unavailable = !capture
                                                                        .get()
                                                                        .card
                                                                        .mutable;
                                                                    style::availability_opacity(
                                                                        unavailable,
                                                                        1.0,
                                                                    )
                                                                })
                                                            })
                                                            .disabled(move || {
                                                                !capture.get().card.mutable
                                                            })
                                                            .on_press(move || {
                                                                let card =
                                                                    capture.get_untracked().card;
                                                                if card.mutable {
                                                                    composing_edit.set(false);
                                                                    editing.set(Some((
                                                                        start_edit_capture
                                                                            .card
                                                                            .item
                                                                            .clone(),
                                                                        card.text,
                                                                    )));
                                                                }
                                                            }),
                                                        ),
                                                )
                                                .child(action(
                                                    row_render.clone(),
                                                    initial.clone(),
                                                    QueueItemAction::Delete,
                                                    crate::i18n::SessionsMessage::SessionQueueDelete,
                                                    copy,
                                                ))
                                        },
                                    ))
                                    .child(when(
                                        move || is_editing.get(),
                                        move || {
                                            let save_render = save_render.clone();
                                            let save_submit = save_submit.clone();
                                            let save_gate = save_gate.clone();
                                            let save_avail = save_avail.clone();
                                            let save_capture_disabled =
                                                save_capture_disabled.clone();
                                            let save_capture_avail = save_capture_avail.clone();
                                            let row_id_value = row_id_draft.clone();
                                            let row_id_input_change = row_id_change.clone();
                                            let save_id = row_id_save.clone();
                                            let submit_id = row_id_submit.clone();
                                            let save_dis_id = row_id_save_disabled.clone();
                                            let save_av_id = row_id_save_avail.clone();
                                            let save_target_opt = save_capture.target.clone();
                                            let submit_target_opt = submit_capture.target.clone();
                                            let orig_text = capture.get_untracked().card.text;
                                            let orig_text_submit = orig_text.clone();
                                            let image_count =
                                                capture.get_untracked().card.image_count;
                                            let save_disabled = move || {
                                                let draft = editing.with(|slot| {
                                                    slot.as_ref()
                                                        .filter(|(id, _)| id == &save_dis_id)
                                                        .map(|(_, text)| text.clone())
                                                        .unwrap_or_default()
                                                });
                                                if draft.trim().is_empty() && image_count == 0 {
                                                    return true;
                                                }
                                                let action = QueueItemAction::ReplaceText {
                                                    text: draft,
                                                };
                                                save_capture_disabled
                                                    .target
                                                    .as_ref()
                                                    .is_none_or(|target| {
                                                        save_gate.queue_disabled(
                                                            target,
                                                            &save_capture_disabled.card.item,
                                                            &action,
                                                        )
                                                    })
                                            };
                                            let save_unavailable = move || {
                                                let draft = editing.with(|slot| {
                                                    slot.as_ref()
                                                        .filter(|(id, _)| id == &save_av_id)
                                                        .map(|(_, text)| text.clone())
                                                        .unwrap_or_default()
                                                });
                                                if draft.trim().is_empty() && image_count == 0 {
                                                    return true;
                                                }
                                                let action = QueueItemAction::ReplaceText {
                                                    text: draft,
                                                };
                                                save_capture_avail
                                                    .target
                                                    .as_ref()
                                                    .is_none_or(|target| {
                                                        save_avail.queue_unavailable(
                                                            target,
                                                            &save_capture_avail.card.item,
                                                            &action,
                                                        )
                                                    })
                                            };
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .gap(px(space::XXS))
                                                .child(
                                                    yield_keyboard_on_focus(
                                                        text_field()
                                                            .test_id("session-queue-edit-input")
                                                            .flex_1()
                                                            .min_w(px(0.0))
                                                            .min_h(px(
                                                                USER_MESSAGE_METADATA_HEIGHT,
                                                            ))
                                                            .style_when(style::is_touch_layout, |s| {
                                                                s.min_h(|| px(style::mobile_touch_target()))
                                                            })
                                                            .auto_focus(true)
                                                            .submit_behavior(SubmitBehavior::Submit)
                                                            .placeholder(move || {
                                                                tr(
                                                                    copy,
                                                                    crate::i18n::SessionsMessage::SessionQueueEditPlaceholder,
                                                                    &[],
                                                                )
                                                            })
                                                            .value(move || {
                                                                editing.with(|slot| {
                                                                    slot.as_ref()
                                                                        .filter(|(id, _)| {
                                                                            id == &row_id_value
                                                                        })
                                                                        .map(|(_, text)| {
                                                                            text.clone()
                                                                        })
                                                                        .unwrap_or_default()
                                                                })
                                                            })
                                                            .on_composition_change(
                                                                move |value: &Composition| {
                                                                    composing_edit
                                                                        .set(value.composing);
                                                                },
                                                            )
                                                            .on_change(move |value: &str| {
                                                                editing.set(Some((
                                                                    row_id_input_change.clone(),
                                                                    value.to_owned(),
                                                                )));
                                                            })
                                                            .on_submit(move |value: &str| {
                                                                if composing_edit.get_untracked() {
                                                                    return;
                                                                }
                                                                let trimmed = value.trim();
                                                                if trimmed.is_empty()
                                                                    && image_count == 0
                                                                {
                                                                    return;
                                                                }
                                                                if trimmed != orig_text_submit.trim()
                                                                    && let Some(target) =
                                                                        submit_target_opt.clone()
                                                                {
                                                                    save_submit.change_queue_item(
                                                                        target,
                                                                        submit_id.clone(),
                                                                        QueueItemAction::ReplaceText {
                                                                            text: trimmed.to_owned(),
                                                                        },
                                                                    );
                                                                }
                                                                editing.set(None);
                                                            }),
                                                    ),
                                                )
                                                .child(
                                                    queue_icon("check", ColorRole::Accent)
                                                    .test_id("session-queue-edit-save")
                                                    .accessibility_label(move || {
                                                        Some(
                                                            tr(
                                                                copy,
                                                                crate::i18n::SessionsMessage::SessionQueueEditSave,
                                                                &[],
                                                            )
                                                            .into(),
                                                        )
                                                    })
                                                    .disabled_style(move |s| {
                                                        s.opacity(move || {
                                                            style::availability_opacity(
                                                                save_unavailable(),
                                                                1.0,
                                                            )
                                                        })
                                                    })
                                                    .disabled(save_disabled)
                                                    .on_press(move || {
                                                        let draft = editing
                                                            .get_untracked()
                                                            .filter(|(id, _)| id == &save_id)
                                                            .map(|(_, text)| text)
                                                            .unwrap_or_default();
                                                        let trimmed = draft.trim();
                                                        if trimmed.is_empty() && image_count == 0 {
                                                            return;
                                                        }
                                                        if trimmed != orig_text.trim()
                                                            && let Some(target) =
                                                                save_target_opt.clone()
                                                        {
                                                            save_render.change_queue_item(
                                                                target,
                                                                save_id.clone(),
                                                                QueueItemAction::ReplaceText {
                                                                    text: trimmed.to_owned(),
                                                                },
                                                            );
                                                        }
                                                        editing.set(None);
                                                    }),
                                                )
                                                .child(
                                                    queue_icon("close", ColorRole::Muted)
                                                    .test_id("session-queue-edit-cancel")
                                                    .accessibility_label(move || {
                                                        Some(
                                                            tr(
                                                                copy,
                                                                crate::i18n::SessionsMessage::SessionQueueEditCancel,
                                                                &[],
                                                            )
                                                            .into(),
                                                        )
                                                    })
                                                    .on_press(move || {
                                                        composing_edit.set(false);
                                                        editing.set(None);
                                                    }),
                                                )
                                        },
                                    ))
                            },
                        )),
                ),
        )
        .style_when(move || rows.with(Vec::is_empty), |s| s.hidden())
}

fn queue_icon(name: &'static str, role: ColorRole) -> ButtonElement {
    button(ButtonTone::Ghost, ButtonSize::Compact)
        .px(px(0.0))
        .w(px(dimension::COMPACT_CONTROL_HEIGHT))
        .h(px(dimension::COMPACT_CONTROL_HEIGHT))
        .style_when(style::is_touch_layout, |s| {
            s.w(|| px(style::mobile_touch_target()))
                .h(|| px(style::mobile_touch_target()))
        })
        .child(
            style::adaptive_icon(name, dimension::COMPACT_ICON, dimension::MOBILE_ICON_SM)
                .text_color(style::color(role))
                .accessibility_elements_hidden(true),
        )
}

fn action(
    state: Composer,
    capture: Capture,
    action: QueueItemAction,
    label: crate::i18n::SessionsMessage,
    copy: Translations,
) -> nsh_core::element::View {
    let gate = state.clone();
    let enabled = capture.clone();
    let avail_gate = state.clone();
    let avail_capture = capture.clone();
    let disabled_action = action.clone();
    let avail_action = action.clone();
    let role = match action {
        QueueItemAction::SendNow => ColorRole::Accent,
        QueueItemAction::Delete => ColorRole::Danger,
        _ => ColorRole::Muted,
    };
    let icon_name = match action {
        QueueItemAction::Edit => "pencil",
        QueueItemAction::Delete => "trash",
        QueueItemAction::Priority => "arrow-up",
        QueueItemAction::MoveUp => "chevron-up",
        QueueItemAction::MoveDown => "chevron-down",
        QueueItemAction::SendNow => "arrow-right",
        QueueItemAction::Resume => "play",
        QueueItemAction::ReplaceText { .. } => "check",
    };
    view()
        .flex_none()
        .tooltip(ui_kit::menu::tooltip(move || tr(copy, label, &[])))
        .child(
            queue_icon(icon_name, role)
                .accessibility_label(move || Some(tr(copy, label, &[]).into()))
                .disabled_style(move |s| {
                    s.opacity(move || {
                        style::availability_opacity(
                            avail_capture.target.as_ref().is_none_or(|target| {
                                avail_gate.queue_unavailable(
                                    target,
                                    &avail_capture.card.item,
                                    &avail_action,
                                )
                            }),
                            1.0,
                        )
                    })
                })
                .disabled(move || {
                    enabled.target.as_ref().is_none_or(|target| {
                        gate.queue_disabled(target, &enabled.card.item, &disabled_action)
                    })
                })
                .on_press(move || {
                    if let Some(target) = &capture.target {
                        state.change_queue_item(
                            target.clone(),
                            capture.card.item.clone(),
                            action.clone(),
                        );
                    }
                }),
        )
}

#[cfg(test)]
mod tests {
    //! Production queue controls in the locked NSH Core; not native AppKit acceptance.
    use std::{
        cell::RefCell,
        collections::{HashMap, HashSet},
        num::NonZeroU64,
        rc::Rc,
        sync::Arc,
    };

    use morino_api::{
        BackendId, ServiceId, SessionKey, WorkspaceKey,
        commands::PromptMode,
        identity::{QueueItemId, RuntimeLease},
    };
    use morino_domain::{RuntimeState, SessionId, session::DraftMode, workspace::WorkspaceId};
    use morino_plugin_sdk::i18n::I18n;
    use nsh_core::{
        ApproxTextEngine, Core, EventKind, EventPayload, MountItem, Points, Size, element::Root,
    };

    use super::{
        super::{ComposerFeedback, ComposerOptions},
        *,
    };
    use crate::{
        composer::{
            NATIVE_COMPONENT,
            edits::EditAck,
            port::SessionPort,
            protocol::{self, EditorEvent, EditorSnapshot, Selection},
            state::ComposerModel,
        },
        controller::{
            AgentIntent, DecisionIntent, DiscoveryIntent, ImportAttachments, QueueIntent,
            QueueView, RemoveAttachment, SendIntent, SettingsSubmission, StopIntent,
            mailbox::Watermarks,
        },
        reading::row::{RowRecord, SessionRow},
    };

    #[derive(Default)]
    struct Port(
        RefCell<Vec<QueueIntent>>,
        RefCell<Vec<ImportAttachments>>,
        RefCell<Option<Vec<(EditAck, String)>>>,
        RefCell<Option<Vec<SendIntent>>>,
        RefCell<Option<Vec<DecisionIntent>>>,
    );
    impl SessionPort for Port {
        fn edit(
            &self,
            key: SessionKey,
            slot: DraftMode,
            binding: u64,
            restoration: u64,
            text: String,
        ) -> Result<u64, String> {
            let mut edits = self.2.borrow_mut();
            let edits = edits
                .as_mut()
                .expect("queue controls never replace native draft text");
            let version = edits.len() as u64 + 1;
            edits.push((
                EditAck {
                    key,
                    slot,
                    binding,
                    restoration,
                    version,
                },
                text,
            ));
            Ok(version)
        }
        fn take_applied_edits(&self) -> Vec<EditAck> {
            vec![]
        }
        fn acknowledge_binding(&self, _: u64, _: SessionKey, _: u64, _: u64) -> Result<(), String> {
            Ok(())
        }
        fn change_queue_item(&self, _: u64, intent: QueueIntent) -> Result<(), String> {
            self.0.borrow_mut().push(intent);
            Ok(())
        }
        fn send(&self, _: u64, intent: SendIntent) -> Result<(), String> {
            self.3
                .borrow_mut()
                .as_mut()
                .expect("unexpected Send")
                .push(intent);
            Ok(())
        }
        fn stop_work(&self, _: u64, _: StopIntent) -> Result<(), String> {
            panic!("priority must not abort")
        }
        fn import_attachments(&self, intent: ImportAttachments) -> Result<(), String> {
            self.1.borrow_mut().push(intent);
            Ok(())
        }
        fn remove_attachment(&self, _: RemoveAttachment) -> Result<(), String> {
            panic!("not used")
        }
        fn discover_commands(&self, _: u64, _: DiscoveryIntent) -> Result<(), String> {
            Ok(())
        }
        fn decide(&self, _: u64, intent: DecisionIntent) -> Result<(), String> {
            self.4
                .borrow_mut()
                .as_mut()
                .expect("unexpected decision")
                .push(intent);
            Ok(())
        }
        fn new_agent_session(&self, _: u64, _: AgentIntent) -> Result<(), String> {
            panic!("not used")
        }
        fn session_settings(&self, _: SettingsSubmission) -> Result<(), String> {
            panic!("not used")
        }
    }
    mod invalidation {
        //! Count production property callbacks and assert live control behavior together.
        use std::collections::HashMap;

        use morino_plugin_sdk::i18n::{I18n, message::UiText};

        use super::*;
        use crate::composer::NATIVE_COMPONENT;

        struct Panel {
            core: Core<ApproxTextEngine>,
            host: nsh_core::NodeId,
            native: nsh_core::NodeId,
            props: HashMap<nsh_core::NodeId, nsh_core::ViewProps>,
        }
        impl Panel {
            fn new() -> Self {
                PANEL.set(true);
                let mut core = Core::new(ApproxTextEngine, Size::new(Points(640.), Points(600.)));
                core.set_components(nsh_base::registry());
                core.set_content_culling(false);
                core.mount_root(&Root::new::<Fixture>(|| ()));
                let mut panel = Self {
                    core,
                    host: Default::default(),
                    native: Default::default(),
                    props: HashMap::new(),
                };
                panel.collect();
                PANEL.set(false);
                panel
            }
            fn collect(&mut self) {
                if let Some(batch) = self.core.commit() {
                    for item in batch.items {
                        match item {
                            MountItem::Component { id, name }
                                if name.as_ref() == NATIVE_COMPONENT =>
                            {
                                self.native = id
                            }
                            MountItem::ViewProps { id, props } => {
                                if props.accessibility.label.as_deref() == Some("engine action") {
                                    self.host = id;
                                }
                                self.props.insert(id, *props);
                            }
                            MountItem::Delete { id } => {
                                self.props.remove(&id);
                            }
                            _ => {}
                        }
                    }
                }
            }
            fn action<T: 'static>(&mut self, action: impl FnOnce() -> T + 'static) -> T {
                let value = Rc::new(RefCell::new(None));
                let output = value.clone();
                ACTION.set(Some(Box::new(move || {
                    *output.borrow_mut() = Some(action())
                })));
                assert!(self.core.component_event(
                    self.host,
                    EventKind::Press,
                    &EventPayload::None
                ));
                self.collect();
                value.borrow_mut().take().unwrap()
            }
            fn editor(
                &mut self,
                c: &Composer,
                kind: protocol::EventKind,
                text: &str,
                marked: bool,
                head: usize,
            ) {
                let c = c.clone();
                let proposal = self.action(move || c.editor_proposal().unwrap());
                assert!(
                    self.core.component_event(
                        self.native,
                        EventKind::NativeEvent,
                        &EventPayload::Native {
                            name: "editor".into(),
                            data: serde_json::to_value(EditorEvent {
                                kind,
                                request_id: Some(proposal.request.request_id),
                                source: Some(proposal.source),
                                authority_request: Some(proposal.authority_request),
                                current: EditorSnapshot {
                                    text: text.into(),
                                    selection: Selection { anchor: head, head },
                                    editable: proposal.request.editable
                                },
                                marked,
                            })
                            .unwrap(),
                        }
                    )
                );
                self.collect();
            }
            fn find_control(
                &self,
                label: impl Into<morino_plugin_sdk::i18n::message::MessageRef>,
            ) -> Option<(nsh_core::NodeId, &nsh_core::ViewProps)> {
                let label = I18n::new(Default::default()).tr_ref(label, &[]);
                self.props
                    .iter()
                    .find(|(_, props)| props.accessibility.label.as_deref() == Some(label.as_str()))
                    .map(|(id, props)| (*id, props))
            }
            fn control(
                &self,
                label: impl Into<morino_plugin_sdk::i18n::message::MessageRef>,
            ) -> (nsh_core::NodeId, &nsh_core::ViewProps) {
                let label = label.into();
                self.find_control(label)
                    .unwrap_or_else(|| panic!("missing control {label:?}"))
            }
            fn disabled(
                &self,
                label: impl Into<morino_plugin_sdk::i18n::message::MessageRef>,
            ) -> bool {
                self.control(label).1.accessibility.state.disabled
            }
        }

        #[test]
        fn send_accepts_committed_text_without_waiting_for_ack_or_disk() {
            let mut panel = Panel::new();
            let (composer, model, port) = FIXTURE.take().unwrap();
            *port.2.borrow_mut() = Some(Vec::new());
            *port.3.borrow_mut() = Some(Vec::new());
            let label = crate::i18n::SessionsMessage::SessionSendAccessibility;
            panel.action(move || {
                model.update(|m| {
                    let draft = &mut m.sessions[0].composer;
                    draft.mode = Some(PromptMode::Prompt);
                    draft.send_context_ready = true;
                })
            });
            panel.editor(
                &composer,
                protocol::EventKind::Adopted,
                "unsent draft",
                false,
                12,
            );
            panel.editor(&composer, protocol::EventKind::Changed, "", false, 0);
            assert!(panel.disabled(label));
            panel.editor(&composer, protocol::EventKind::Changed, " \n", false, 2);
            assert!(panel.disabled(label));
            panel.editor(&composer, protocol::EventKind::Changed, "中文", true, 2);
            assert!(!panel.disabled(label));
            panel.editor(&composer, protocol::EventKind::Changed, "中文", false, 2);
            assert!(!panel.disabled(label));
            let c = composer.clone();
            panel.action(move || {
                c.send();
                c.send();
                c.submit_pending();
            });
            assert!(port.3.borrow().as_ref().unwrap().is_empty());
            let (ack, text) = port.2.borrow().as_ref().unwrap().last().unwrap().clone();
            let c = composer.clone();
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.edit_version = ack.version;
                    m.sessions[0].composer.text = text;
                });
                c.retire_applied_edits(vec![ack]);
            });
            assert!(port.3.borrow().as_ref().unwrap().is_empty());
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.sendable = true;
                    m.sessions[0].composer.durable_revision = Some(7);
                });
                composer.retire_applied_edits(vec![]);
                composer.retire_applied_edits(vec![]);
            });
            let sends = port.3.borrow();
            let [sent] = sends.as_deref().unwrap() else {
                panic!("expected one Send")
            };
            assert_eq!(sent.text, "中文");
            assert_eq!(sent.durable_revision, 7);
        }

        #[test]
        fn native_candidate_and_caret_updates_do_not_recompute_unchanged_control_properties() {
            let mut panel = Panel::new();
            let (composer, model, port) = FIXTURE.take().unwrap();
            *port.2.borrow_mut() = Some(Vec::new());
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.send_context_ready = true;
                    m.sessions[0].composer.sendable = true;
                })
            });
            panel.editor(
                &composer,
                protocol::EventKind::Adopted,
                "unsent draft",
                false,
                12,
            );
            let send = panel
                .control(crate::i18n::SessionsMessage::SessionSendAccessibility)
                .0;
            let add = panel
                .control(crate::i18n::SessionsMessage::ComposerAttachmentAdd)
                .0;
            assert!(!panel.disabled(crate::i18n::SessionsMessage::SessionSendAccessibility));
            assert!(!panel.disabled(crate::i18n::SessionsMessage::ComposerAttachmentAdd));
            panel.editor(
                &composer,
                protocol::EventKind::Changed,
                "unsent draft候",
                true,
                13,
            );
            assert!(!panel.disabled(crate::i18n::SessionsMessage::SessionSendAccessibility));
            assert!(!panel.disabled(crate::i18n::SessionsMessage::ComposerAttachmentAdd));
            super::super::super::probes::take();
            for (text, head) in [
                ("unsent draft候选", 14),
                ("unsent draft候選", 14),
                ("unsent draft候選", 13),
                ("unsent draft候選", 14),
            ] {
                panel.editor(&composer, protocol::EventKind::Changed, text, true, head);
            }
            let counts = super::super::super::probes::take();
            assert_eq!(
                counts,
                (0, 0),
                "stable marked-input controls recomputed: {counts:?}"
            );
            assert!(!panel.disabled(crate::i18n::SessionsMessage::SessionSendAccessibility));
            assert!(!panel.disabled(crate::i18n::SessionsMessage::ComposerAttachmentAdd));
            panel.editor(
                &composer,
                protocol::EventKind::Changed,
                "unsent draft",
                false,
                12,
            );
            assert!(
                !panel.disabled(crate::i18n::SessionsMessage::SessionSendAccessibility),
                "committed text can be submitted before its worker ACK"
            );
            super::super::super::probes::take();
            let c = composer.clone();
            panel.action(move || nsh_core::element::batch(|| c.submit_pending()));
            let ack = port.2.borrow().as_ref().unwrap().last().unwrap().0.clone();
            let c = composer.clone();
            panel.action(move || {
                nsh_core::element::batch(|| {
                    model.update(|m| {
                        m.sessions[0].composer.edit_version = ack.version;
                        m.sessions[0].composer.sendable = false;
                        m.sessions[0].composer.status =
                            UiText::from_ref(crate::i18n::SessionsMessage::ComposerSavingDraft);
                    });
                    c.retire_applied_edits(vec![ack]);
                })
            });
            assert!(
                !panel.disabled(crate::i18n::SessionsMessage::SessionSendAccessibility),
                "edit ACK must not withdraw Send while the draft is still saving"
            );
            panel.editor(
                &composer,
                protocol::EventKind::Adopted,
                "unsent draft",
                false,
                12,
            );
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.sendable = true;
                    m.sessions[0].composer.durable_revision = Some(7);
                })
            });
            assert_eq!(
                super::super::super::probes::take().0,
                0,
                "ACK and save must not republish Send props"
            );
            assert!(!panel.disabled(crate::i18n::SessionsMessage::ComposerAttachmentAdd));
            assert_eq!(
                panel
                    .control(crate::i18n::SessionsMessage::SessionSendAccessibility)
                    .0,
                send
            );
            assert_eq!(
                panel
                    .control(crate::i18n::SessionsMessage::ComposerAttachmentAdd)
                    .0,
                add
            );
            super::super::super::probes::take();
            for head in [11, 12, 11, 12] {
                panel.editor(
                    &composer,
                    protocol::EventKind::Changed,
                    "unsent draft",
                    false,
                    head,
                );
            }
            assert_eq!(
                super::super::super::probes::take(),
                (0, 0),
                "unmarked caret motion must not republish unchanged button properties"
            );

            assert!(
                panel
                    .find_control(crate::i18n::SessionsMessage::SessionStopAccessibility)
                    .is_none()
            );

            // The equality boundary must not freeze real admission or label changes.
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.send_context_ready = false;
                    m.sessions[0].composer.sendable = false;
                    m.sessions[0].composer.removable = false;
                    m.sessions[0].stop.visible = true;
                    m.sessions[0].stop.enabled = true;
                    m.sessions[0].composer.mode = Some(PromptMode::FollowUp);
                })
            });
            assert!(panel.disabled(crate::i18n::SessionsMessage::SessionQueueAdd));
            assert!(panel.disabled(crate::i18n::SessionsMessage::ComposerAttachmentAdd));
            assert!(!panel.disabled(crate::i18n::SessionsMessage::SessionStopAccessibility));
            assert_eq!(
                panel
                    .control(crate::i18n::SessionsMessage::SessionQueueAdd)
                    .0,
                send
            );
            panel.action(move || {
                model.update(|m| {
                    m.sessions[0].composer.sendable = true;
                    m.sessions[0].composer.removable = true;
                    m.sessions[0].stop.enabled = false;
                    m.sessions[0].composer.mode = Some(PromptMode::Prompt);
                })
            });
            assert!(!panel.disabled(crate::i18n::SessionsMessage::SessionSendAccessibility));
            assert!(!panel.disabled(crate::i18n::SessionsMessage::ComposerAttachmentAdd));
            assert!(panel.disabled(crate::i18n::SessionsMessage::SessionStopAccessibility));

            let selected = SELECTED.take().unwrap();
            panel.action(move || selected.set(None));
            assert!(
                panel
                    .find_control(crate::i18n::SessionsMessage::SessionStopAccessibility)
                    .is_none()
            );
            assert!(panel.disabled(crate::i18n::SessionsMessage::SessionSendAccessibility));
            assert!(panel.disabled(crate::i18n::SessionsMessage::ComposerAttachmentAdd));
            // Complete the real revocation before asking the native host to adopt the
            // selected source again; selection alone never acknowledges a proposal.
            panel.editor(
                &composer,
                protocol::EventKind::Adopted,
                "unsent draft",
                false,
                12,
            );
            panel.action(move || selected.set(Some(model.with(|m| m.sessions[0].key.clone()))));
            panel.editor(
                &composer,
                protocol::EventKind::Adopted,
                "unsent draft",
                false,
                12,
            );
            assert!(!panel.disabled(crate::i18n::SessionsMessage::SessionSendAccessibility));
            assert!(!panel.disabled(crate::i18n::SessionsMessage::ComposerAttachmentAdd));
        }
    }

    type FixtureState = (Composer, Signal<ComposerModel>, Rc<Port>);
    thread_local! {
        static FIXTURE: RefCell<Option<FixtureState>> = const { RefCell::new(None) };
        static ACTION: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
        static PANEL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static SELECTED: std::cell::Cell<Option<Signal<Option<SessionKey>>>> = const { std::cell::Cell::new(None) };
        static TOASTS: RefCell<Vec<Notice>> = const { RefCell::new(Vec::new()) };
        static STACK_COUNT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }
    #[component]
    fn Fixture() -> impl IntoElement {
        let service = ServiceId {
            backend: BackendId::parse("queue-ui").unwrap(),
            epoch: 1,
        };
        let key = SessionKey {
            workspace: WorkspaceKey {
                backend: service.backend.clone(),
                workspace: WorkspaceId::parse("workspace").unwrap(),
            },
            session: SessionId::new("session"),
        };
        let target = StopTarget {
            lease: RuntimeLease {
                service: service.clone(),
                session: key.clone(),
                generation: 1,
            },
            incarnation: 1,
        };
        let mut row = SessionRow::from_record(RowRecord {
            reading_namespace: 0,
            key: key.clone(),
            title: "session".into(),
            state: RuntimeState::Running,
            revision: 1,
            generation: Some(1),
            incarnation: Some(1),
            transcript: Default::default(),
            composer: Default::default(),
            completion: Default::default(),
            agent: Default::default(),
            session_settings: Default::default(),
            subagents: Default::default(),
            stop: Default::default(),
            queue: QueueView::default(),
            recovery_status: String::new(),
            permissions: vec![],
            extension: None,
            permission_timeout: None,
            history_error: None,
        });
        row.composer.binding = 1;
        row.composer.editable = true;
        row.composer.removable = true;
        row.composer.text = "unsent draft".into();
        row.queue.target = Some(target.clone());
        row.queue.cards = (1..=2)
            .map(|sequence| QueueCard {
                item: QueueItemId::new(target.lease.clone(), NonZeroU64::new(sequence).unwrap()),
                mode: PromptMode::FollowUp,
                text: "equal caption 中文".into(),
                image_count: 2,
                mutable: true,
                resume: sequence == 1,
                priority: true,
                send_now: true,
                can_move_up: sequence > 1,
                can_move_down: sequence < 2,
            })
            .collect();
        if let Some(count) = STACK_COUNT.get() {
            let template = row.queue.cards[0].clone();
            row.queue.cards = (1..=count)
                .map(|i| {
                    let mut card = template.clone();
                    card.item = QueueItemId::new(
                        card.item.lease().clone(),
                        NonZeroU64::new(i as u64).unwrap(),
                    );
                    card.resume = false;
                    card.can_move_up = i > 1;
                    card.can_move_down = i < count;
                    card.text = if i == 1 {
                        String::new()
                    } else {
                        format!("排队消息 {i}: {}", "unbroken/long/path/".repeat(40))
                    };
                    card
                })
                .collect();
        }
        row.queue.clearable = !row.queue.cards.is_empty();
        let model = signal_with(
            ComposerModel {
                request: 1,
                connected: true,
                workspace: Some(row.key.workspace.clone()),
                service: Some(service),
                sessions: vec![row],
                permission_submission: 0,
                error: None,
            },
            SignalEquals::Never,
        );
        let port = Rc::new(Port::default());
        let selected = signal(Some(key));
        SELECTED.set(Some(selected));
        let composer = Composer::new(model, selected, Some(port.clone()), Rc::new(|| {}));
        composer.start();
        let copy = signal_with(
            Rc::new(RefCell::new(I18n::new(Default::default()))),
            SignalEquals::Never,
        )
        .read_only();
        FIXTURE.set(Some((composer.clone(), model, port)));
        provide_context(ComposerFeedback(Rc::new(|message, level| {
            TOASTS.with(|toasts| toasts.borrow_mut().push((message, level)))
        })));
        let root = view().label("engine action").on_press(|| {
            if let Some(action) = ACTION.take() {
                action();
            }
        });
        if PANEL.get() {
            root.child(super::super::panel(
                composer,
                view(),
                signal(600.0),
                computed(|| false),
                copy,
                ComposerOptions {
                    ui_font_family: computed(|| None),
                    focus: None,
                },
            ))
        } else {
            root.child(status(
                composer,
                signal(if STACK_COUNT.get().is_some() {
                    300.0
                } else {
                    600.0
                }),
                copy,
            ))
        }
    }
    fn action(
        core: &mut Core<ApproxTextEngine>,
        host: nsh_core::NodeId,
        action: impl FnOnce() + 'static,
    ) {
        ACTION.set(Some(Box::new(action)));
        core.component_event(host, EventKind::Press, &EventPayload::None);
        core.commit();
    }
    #[test]
    fn mounted_permission_shows_command_and_agent_choices_without_submitting_on_disclosure() {
        use morino_domain::session::permission::{
            PermissionDecision, PermissionOption, PermissionOptionKind, PermissionRequest,
        };

        use crate::controller::{PermissionTarget, PermissionView};

        const COMMAND: &str = "git status --short\ngit diff --stat";
        const DENY: &str = "Skip this action";
        const ALLOW: &str = "Run just this once";
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(320.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        PANEL.set(true);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let host = core
            .commit()
            .unwrap()
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("engine action") =>
                {
                    Some(id)
                }
                _ => None,
            })
            .unwrap();
        PANEL.set(false);
        let (composer, model, port) = FIXTURE.take().unwrap();
        *port.4.borrow_mut() = Some(vec![]);
        ACTION.set(Some(Box::new(move || {
            let proposal = composer.editor_proposal().unwrap();
            composer.editor_event(&EditorEvent {
                kind: protocol::EventKind::Adopted,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source),
                authority_request: Some(proposal.authority_request),
                current: EditorSnapshot {
                    text: proposal.request.text,
                    selection: Selection::default(),
                    editable: proposal.request.editable,
                },
                marked: false,
            });
            assert!(composer.permission_source().is_some());
            model.update(|m| {
                let session = m.sessions[0].key.clone();
                m.sessions[0].permissions.push(PermissionView {
                    target: PermissionTarget {
                        service: m.service.clone().expect("service"),
                        session,
                        generation: 1,
                        incarnation: Some(1),
                        request: "internal-request-id".into(),
                    },
                    request: PermissionRequest::new(
                        "internal-request-id".into(),
                        "internal-tool".into(),
                        COMMAND.into(),
                        vec![
                            PermissionOption::new(
                                "deny-id".into(),
                                DENY.into(),
                                PermissionOptionKind::RejectOnce,
                            ),
                            PermissionOption::new(
                                "allow-id".into(),
                                ALLOW.into(),
                                PermissionOptionKind::AllowOnce,
                            ),
                        ],
                    ),
                    enabled: true,
                    status: String::new(),
                })
            });
        })));
        core.component_event(host, EventKind::Press, &EventPayload::None);
        let mut buttons = HashMap::new();
        let mut texts = Vec::new();
        for item in core.commit().unwrap().items {
            match item {
                MountItem::ViewProps { id, props } => {
                    if let Some(label) = props.accessibility.label
                        && [DENY, ALLOW, "Show full command"].contains(&label.as_ref())
                    {
                        assert!(!props.accessibility.state.disabled);
                        assert!(!props.accessibility.state.selected);
                        buttons.insert(label.to_string(), id);
                    }
                }
                MountItem::Text { text, .. } => texts.push(text.text.clone()),
                _ => {}
            }
        }
        assert!(
            texts.iter().any(|text| text == "git status --short"),
            "mounted text: {texts:?}; buttons: {buttons:?}"
        );
        assert!(
            texts.iter().any(|text| text == "internal-tool"),
            "the permission header names the requesting tool"
        );
        assert!(
            !texts.iter().any(|text| text.contains("internal-request-id")
                || text.contains("Choose a response")
                || text.contains("git diff --stat"))
        );
        let deny = core.measure(buttons[DENY]).unwrap();
        let allow = core.measure(buttons[ALLOW]).unwrap();
        assert!(
            deny.page.y < allow.page.y
                || (deny.page.y == allow.page.y && deny.page.x < allow.page.x)
        );
        assert!(allow.page.x + allow.frame.size.width <= Points(320.0));
        assert!(port.4.borrow().as_ref().unwrap().is_empty());

        let toggle = buttons["Show full command"];
        core.component_event(toggle, EventKind::Press, &EventPayload::None);
        let expanded = core.commit().unwrap();
        assert!(expanded.items.into_iter().any(|item| match item {
            MountItem::Text { text, .. } => text.text == COMMAND,
            _ => false,
        }));
        assert!(port.4.borrow().as_ref().unwrap().is_empty());
        core.component_event(buttons[DENY], EventKind::Press, &EventPayload::None);
        core.commit();
        core.component_event(buttons[DENY], EventKind::Press, &EventPayload::None);
        core.commit();
        let recorded = port.4.borrow();
        let [intent] = recorded.as_ref().unwrap().as_slice() else {
            panic!("one explicit decision")
        };
        assert_eq!(
            intent.decision,
            PermissionDecision::Select("deny-id".into())
        );
        assert_eq!(intent.request.title, COMMAND);
        assert_eq!(intent.target.request, "internal-request-id");
    }

    #[test]
    fn temporary_settings_disable_is_not_a_diagnostic_but_explicit_errors_still_notify() {
        use morino_api::snapshots::{SettingAction, SettingConnection, SettingControl};
        PANEL.set(true);
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(390.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut mount = StackMount::default();
        mount.collect(&mut core);
        PANEL.set(false);
        let (_, model, _) = FIXTURE.take().unwrap();
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        for _ in 0..2 {
            for enabled in [true, false, true] {
                action(&mut core, mount.host, move || {
                    model.update(|m| {
                        let session = m.sessions[0].key.clone();
                        let settings = Arc::make_mut(&mut m.sessions[0].session_settings);
                        settings.model = Some(SettingControl::new("model", enabled, vec![]));
                        settings.thinking = Some(SettingControl::new("thinking", enabled, vec![]));
                        settings.connect = Some(SettingConnection::new(
                            SettingAction::EnsureRuntime { session },
                            enabled,
                            false,
                            None,
                        ));
                        m.sessions[0].agent.control =
                            Some(SettingControl::new("agent", enabled, vec![]));
                    })
                });
                mount.collect(&mut core);
            }
        }
        assert!(
            TOASTS.with(|toasts| toasts.borrow().is_empty()),
            "disabled admission is normal state, not an unavailable warning"
        );
        action(&mut core, mount.host, move || {
            model.update(|m| {
                let settings = Arc::make_mut(&mut m.sessions[0].session_settings);
                settings.model.as_mut().unwrap().error = Some("explicit model error".into());
            })
        });
        mount.collect(&mut core);
        assert!(TOASTS.with(|toasts| {
            toasts
                .borrow()
                .iter()
                .any(|(message, _)| *message == UiText::verbatim("explicit model error"))
        }));
        action(&mut core, mount.host, move || {
            model.update(|m| {
                let settings = Arc::make_mut(&mut m.sessions[0].session_settings);
                settings.model.as_mut().unwrap().error = None;
                settings.thinking.as_mut().unwrap().loading = true;
                settings.connect.as_mut().unwrap().error = Some("explicit connection error".into());
            })
        });
        mount.collect(&mut core);
        assert!(TOASTS.with(|toasts| {
            toasts
                .borrow()
                .iter()
                .any(|(message, _)| *message == UiText::verbatim("explicit connection error"))
        }));
        action(&mut core, mount.host, move || {
            model.update(|m| {
                Arc::make_mut(&mut m.sessions[0].session_settings).status =
                    "authored receipt".into();
            })
        });
        mount.collect(&mut core);
        assert!(TOASTS.with(|toasts| {
            toasts
                .borrow()
                .iter()
                .any(|(message, _)| *message == UiText::verbatim("authored receipt"))
        }));
    }

    #[test]
    fn mounted_queue_buttons_use_exact_occurrence_and_never_abort_or_replace_native_draft() {
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(390.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut host = None;
        let mut edit = vec![];
        let mut move_up = vec![];
        let mut steer_now = vec![];
        for item in core.commit().unwrap().items {
            if let MountItem::ViewProps { id, props } = item {
                match props.accessibility.label.as_deref() {
                    Some("engine action") => host = Some(id),
                    Some("Edit queued message") => edit.push(id),
                    Some("Move up") => move_up.push(id),
                    Some("Steer now") => steer_now.push(id),
                    _ => {}
                }
            }
        }
        assert_eq!(edit.len(), 2);
        assert_eq!(move_up.len(), 2);
        assert_eq!(
            steer_now.len(),
            2,
            "hidden on non-steering agent rows via style"
        );
        move_up.sort_by(|a, b| {
            core.measure(*a)
                .unwrap()
                .page
                .y
                .0
                .total_cmp(&core.measure(*b).unwrap().page.y.0)
        });
        edit.sort_by(|a, b| {
            core.measure(*a)
                .unwrap()
                .page
                .y
                .0
                .total_cmp(&core.measure(*b).unwrap().page.y.0)
        });
        let (composer, model, port) = FIXTURE.take().unwrap();
        let adopted = composer.clone();
        action(&mut core, host.unwrap(), move || {
            let proposal = adopted.editor_proposal().unwrap();
            adopted.editor_event(&EditorEvent {
                kind: protocol::EventKind::Adopted,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source),
                authority_request: Some(proposal.authority_request),
                current: EditorSnapshot {
                    text: proposal.request.text,
                    selection: Selection::default(),
                    editable: proposal.request.editable,
                },
                marked: false,
            });
            assert!(adopted.permission_source().is_some());
        });
        core.component_event(move_up[1], EventKind::Press, &EventPayload::None);
        core.commit();
        assert_eq!(port.0.borrow().len(), 1);
        assert_eq!(
            port.0.borrow()[0].item.sequence().get(),
            2,
            "equal captions do not alias"
        );
        assert_eq!(port.0.borrow()[0].action, QueueItemAction::MoveUp);
        action(&mut core, host.unwrap(), move || {
            assert_eq!(
                model.with(|m| m.sessions[0].composer.text.clone()),
                "unsent draft"
            )
        });
        core.component_event(move_up[1], EventKind::Press, &EventPayload::None);
        core.commit();
        assert_eq!(
            port.0.borrow().len(),
            1,
            "pending admission latch prevents duplicate click"
        );
        let next = composer.clone();
        let observed_port = port.clone();
        action(&mut core, host.unwrap(), move || {
            let submission = port.0.borrow()[0].submission;
            next.observe_watermarks(Watermarks {
                queue: submission,
                ..Default::default()
            });
            model.update(|m| {
                for c in &mut m.sessions[0].queue.cards {
                    c.mutable = false;
                    c.can_move_up = false;
                    c.can_move_down = false;
                }
            });
        });
        core.component_event(edit[0], EventKind::Press, &EventPayload::None);
        core.commit();
        assert_eq!(observed_port.0.borrow().len(), 1);
    }

    #[test]
    fn pause_banner_displays_reason_and_inline_resume_clear_without_duplicate_toast() {
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(420.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut mount = StackMount::default();
        mount.collect(&mut core);
        let (composer, model, port) = FIXTURE.take().unwrap();
        ACTION.set(Some(Box::new(move || {
            let proposal = composer.editor_proposal().unwrap();
            composer.editor_event(&EditorEvent {
                kind: protocol::EventKind::Adopted,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source),
                authority_request: Some(proposal.authority_request),
                current: EditorSnapshot {
                    text: proposal.request.text,
                    selection: Selection::default(),
                    editable: proposal.request.editable,
                },
                marked: false,
            });
            model.update(|m| {
                m.sessions[0].queue.paused = true;
                m.sessions[0].queue.pause_reason = Some(QueuePauseReason::TurnFailed);
                m.sessions[0].queue.resumable = true;
                m.sessions[0].queue.clearable = true;
            });
        })));
        core.component_event(mount.host, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        assert!(
            TOASTS.with(|t| t.borrow().is_empty()),
            "paused banner must not double-fire a toast"
        );
        assert!(
            mount
                .texts
                .values()
                .any(|t| t == "Previous turn failed. Queue paused."),
            "pause banner shows exact reason: {:?}",
            mount.texts.values().collect::<Vec<_>>()
        );
        let resume_id = *mount
            .labels
            .iter()
            .find(|(_, label)| label.as_str() == "Resume")
            .expect("inline Resume button")
            .0;
        core.component_event(resume_id, EventKind::Press, &EventPayload::None);
        core.commit();
        assert_eq!(port.0.borrow().len(), 1);
        assert_eq!(port.0.borrow()[0].action, QueueItemAction::Resume);
    }

    #[test]
    fn inline_edit_replaces_text_in_place_without_touching_main_draft() {
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(420.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut mount = StackMount::default();
        mount.collect(&mut core);
        let (composer, _model, port) = FIXTURE.take().unwrap();
        *port.2.borrow_mut() = None; // panic if main draft edit() is ever called
        action(&mut core, mount.host, move || {
            let proposal = composer.editor_proposal().unwrap();
            composer.editor_event(&EditorEvent {
                kind: protocol::EventKind::Adopted,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source),
                authority_request: Some(proposal.authority_request),
                current: EditorSnapshot {
                    text: proposal.request.text,
                    selection: Selection::default(),
                    editable: proposal.request.editable,
                },
                marked: false,
            });
        });
        mount.collect(&mut core);
        let edit_btn = mount.edits[0];
        core.component_event(edit_btn, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        let input_id = mount
            .test_ids
            .iter()
            .find(|(_, name)| name.as_str() == "session-queue-edit-input")
            .expect("inline edit input mounted")
            .0;
        let save_id = *mount
            .labels
            .iter()
            .find(|(_, label)| label.as_str() == "Save")
            .expect("inline Save button")
            .0;
        core.input_changed(*input_id, "updated in place", 1);
        assert!(core.component_event(
            *input_id,
            EventKind::ChangeText,
            &EventPayload::Text {
                text: "updated in place".into(),
                count: 1,
            }
        ));
        mount.collect(&mut core);
        core.component_event(save_id, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        assert_eq!(port.0.borrow().len(), 1);
        assert_eq!(
            port.0.borrow()[0].action,
            QueueItemAction::ReplaceText {
                text: "updated in place".into(),
            }
        );
    }

    #[derive(Default)]
    struct StackMount {
        texts: HashMap<nsh_core::NodeId, String>,
        edits: Vec<nsh_core::NodeId>,
        parents: HashMap<nsh_core::NodeId, nsh_core::NodeId>,
        viewport: Option<nsh_core::NodeId>,
        host: nsh_core::NodeId,
        labels: HashMap<nsh_core::NodeId, String>,
        test_ids: HashMap<nsh_core::NodeId, String>,
        indicators: HashMap<nsh_core::NodeId, bool>,
        scrolling: HashMap<nsh_core::NodeId, bool>,
        content: HashMap<nsh_core::NodeId, Size<Points>>,
        keyboard_actions: HashSet<nsh_core::NodeId>,
    }
    impl StackMount {
        fn collect(&mut self, core: &mut Core<ApproxTextEngine>) {
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props } => {
                            if props.accessibility.label.as_deref() == Some("engine action") {
                                self.host = id;
                            }
                            if props.accessibility.label.as_deref() == Some("Edit queued message")
                                && !self.edits.contains(&id)
                            {
                                self.edits.push(id);
                            }
                            if props.focus_stop(true)
                                && props.accessibility.label.as_deref().is_some_and(|label| {
                                    [
                                        "Edit queued message",
                                        "Delete queued message",
                                        "Move up",
                                        "Move down",
                                        "Steer now",
                                        "Resume",
                                    ]
                                    .contains(&label)
                                })
                            {
                                self.keyboard_actions.insert(id);
                            }
                            if props.test_id.as_deref() == Some("session-queue-viewport") {
                                self.viewport = Some(id);
                            }
                            if let Some(test_id) = props.test_id.clone() {
                                self.test_ids.insert(id, test_id.to_string());
                            }
                            if let Some(label) = props.accessibility.label.clone() {
                                self.labels.insert(id, label.to_string());
                            }
                        }
                        MountItem::ScrollConfig {
                            id,
                            scrollbar_visible,
                            ..
                        } => {
                            self.indicators.insert(id, scrollbar_visible);
                        }
                        MountItem::ScrollBehavior { id, behavior } => {
                            self.scrolling.insert(id, behavior.enabled);
                        }
                        MountItem::ScrollContent { id, size } => {
                            self.content.insert(id, size);
                        }
                        MountItem::Insert { parent, child, .. } => {
                            self.parents.insert(child, parent);
                        }
                        MountItem::Text { id, text, .. } => {
                            self.texts.insert(id, text.text.to_string());
                        }
                        MountItem::Remove { id } => {
                            self.labels.remove(&id);
                            self.test_ids.remove(&id);
                            self.texts.remove(&id);
                            self.edits.retain(|key| *key != id);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    #[test]
    fn queue_row_uses_composer_fill_and_retains_hover_in_both_appearances() {
        use morino_ui_kit::design;
        use nsh_core::{element::Environment, platform::Appearance, tailwind::state::HOVERED};

        STACK_COUNT.set(Some(1));
        for dark in [false, true] {
            let size = Size::new(Points(320.0), Points(300.0));
            let mut core = Core::new(ApproxTextEngine, size);
            core.set_components(nsh_base::registry());
            core.set_environment(Environment {
                dark,
                window: size,
                ..Default::default()
            });
            core.set_appearance(if dark {
                Appearance::Dark
            } else {
                Appearance::Light
            });
            core.mount_root(&Root::new::<Fixture>(|| ()));
            let initial = core.commit().unwrap().items;
            let row = initial
                .iter()
                .find_map(|item| match item {
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some("session-queue-row") =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
                .expect("mounted queue row");
            let card = initial
                .iter()
                .find_map(|item| match item {
                    MountItem::ViewProps { id, props }
                        if props.test_id.as_deref() == Some("session-queue-card") =>
                    {
                        Some(*id)
                    }
                    _ => None,
                })
                .expect("mounted queue card");
            let assert_fill = |items: &[MountItem], target_id: u32, role| {
                let pair = design::color(role);
                let expected =
                    nsh_core::color::rgb(if dark { pair.dark } else { pair.light }).to_packed();
                assert!(
                    items.iter().any(|item| matches!(item,
                        MountItem::ViewStyle { id, style }
                            if *id == target_id && style.background_color == expected
                    )),
                    "queue element should resolve {role:?} (dark = {dark})"
                );
            };
            assert_fill(&initial, card, ColorRole::SelectedRow);
            core.set_states(row, HOVERED);
            assert_fill(&core.commit().unwrap().items, row, ColorRole::Hover);
        }
        STACK_COUNT.set(None);
    }

    #[test]
    fn queue_preserves_summary_and_separate_touch_targets() {
        use nsh_core::{
            element::Environment,
            platform::{Idiom, Os},
        };
        for (width, os, idiom, target) in [
            (296.0, Os::Ios, Idiom::Phone, dimension::MOBILE_TOUCH),
            (320.0, Os::Android, Idiom::Phone, dimension::ANDROID_TOUCH),
            (390.0, Os::Ios, Idiom::Phone, dimension::MOBILE_TOUCH),
            (
                820.0,
                Os::MacOs,
                Idiom::Desktop,
                dimension::COMPACT_CONTROL_HEIGHT,
            ),
        ] {
            for count in [1, 3] {
                STACK_COUNT.set(Some(count));
                let size = Size::new(Points(width), Points(600.0));
                let mut core = Core::new(ApproxTextEngine, size);
                core.set_components(nsh_base::registry());
                core.set_environment(Environment {
                    window: size,
                    os,
                    idiom,
                    ..Default::default()
                });
                core.set_content_culling(false);
                core.mount_root(&Root::new::<Fixture>(|| ()));
                let mut mount = StackMount::default();
                mount.collect(&mut core);
                let (_, model, _) = FIXTURE.take().unwrap();
                action(&mut core, mount.host, move || {
                    model.update(|m| m.sessions[0].queue.steering = true)
                });
                mount.collect(&mut core);
                let mut buttons: Vec<(f32, f32)> = vec![];
                for (id, label) in &mount.labels {
                    if ![
                        "Edit queued message",
                        "Delete queued message",
                        "Steer now",
                        "Move up",
                        "Move down",
                    ]
                    .contains(&label.as_str())
                    {
                        continue;
                    }
                    let b = core.measure(*id).unwrap();
                    if b.frame.size.width.0 == 0.0 {
                        continue;
                    }
                    assert!(
                        b.frame.size.width.0 >= target && b.frame.size.height.0 >= target,
                        "{label} {width} {:?}",
                        b.frame
                    );
                    assert!(
                        b.page.x.0 >= 0.0 && b.page.x.0 + b.frame.size.width.0 <= width,
                        "{label} {width} {:?}",
                        b.page
                    );
                    for &(x, y) in &buttons {
                        assert!(
                            (b.page.x.0 - x).abs() >= target || (b.page.y.0 - y).abs() >= target
                        );
                    }
                    buttons.push((b.page.x.0, b.page.y.0));
                }
                assert_eq!(buttons.len(), count * 3 + (count - 1) * 2);
                for (id, name) in &mount.test_ids {
                    let b = core.measure(*id).unwrap();
                    match name.as_str() {
                        "session-queue-summary" => assert!(
                            b.frame.size.width.0 >= 90.0,
                            "{width} {count} {:?}",
                            b.frame
                        ),
                        "session-queue-header" => {
                            panic!("session-queue-header must not be rendered")
                        }
                        _ => {}
                    }
                }
                STACK_COUNT.set(None);
            }
        }
    }

    #[test]
    fn compact_queue_stack_counts_caps_and_reorders_stable_items_without_visible_action_prose() {
        for count in [0, 1, 3, 12] {
            STACK_COUNT.set(Some(count));
            let mut core = Core::new(ApproxTextEngine, Size::new(Points(320.0), Points(300.0)));
            core.set_components(nsh_base::registry());
            core.set_content_culling(false);
            core.mount_root(&Root::new::<Fixture>(|| ()));
            let mut mount = StackMount::default();
            mount.collect(&mut core);
            let composer = FIXTURE.with(|f| f.borrow().as_ref().unwrap().0.clone());
            ACTION.set(Some(Box::new(move || {
                let proposal = composer.editor_proposal().unwrap();
                composer.editor_event(&EditorEvent {
                    kind: protocol::EventKind::Adopted,
                    request_id: Some(proposal.request.request_id),
                    source: Some(proposal.source),
                    authority_request: Some(proposal.authority_request),
                    current: EditorSnapshot {
                        text: proposal.request.text,
                        selection: Selection::default(),
                        editable: proposal.request.editable,
                    },
                    marked: false,
                });
            })));
            core.component_event(mount.host, EventKind::Press, &EventPayload::None);
            mount.collect(&mut core);
            assert_eq!(mount.edits.len(), count);
            for text in mount.texts.values() {
                assert!(
                    ![
                        "Edit queued message",
                        "Delete queued message",
                        "Queue action acknowledged",
                        "Priority does not interrupt"
                    ]
                    .iter()
                    .any(|label| text.contains(label)),
                    "no permanent action/explanation prose: {text}"
                );
            }
            if count > 0 {
                let viewport_id = mount.viewport.unwrap();
                let viewport = core.measure(viewport_id).unwrap();
                assert!(!mount.indicators[&viewport_id], "only indicator hidden");
                assert!(mount.scrolling.get(&viewport_id).copied().unwrap_or(true));
                assert!(viewport.frame.size.height.0 <= viewport_height(300.0) + 0.1);
                let right = viewport.page.x.0 + viewport.frame.size.width.0;
                assert!(
                    mount.content[&viewport_id].width.0 <= viewport.frame.size.width.0 + 0.1,
                    "long summaries and image counts must not introduce horizontal scrolling"
                );
                assert!(
                    mount.keyboard_actions.len() >= count * 3,
                    "all queue controls remain keyboard stops"
                );
                for (id, label) in &mount.labels {
                    if label == "Delete queued message" {
                        let button = core.measure(*id).unwrap();
                        let inset = right - (button.page.x.0 + button.frame.size.width.0);
                        assert!(
                            (inset
                                - crate::style::dimension::COMPOSER_TOOLBAR_INSET_X
                                - dimension::BORDER)
                                .abs()
                                <= 1.0,
                            "the trailing action aligns with the composer toolbar: {inset}"
                        );
                    }
                }
                if count == 12 {
                    assert!(
                        mount.content[&viewport_id].height.0 > viewport.frame.size.height.0,
                        "overflow remains scroll content"
                    );
                    let last = *mount
                        .edits
                        .iter()
                        .max_by(|a, b| {
                            core.measure(**a)
                                .unwrap()
                                .page
                                .y
                                .0
                                .total_cmp(&core.measure(**b).unwrap().page.y.0)
                        })
                        .unwrap();
                    let before = core.measure(last).unwrap().page.y.0;
                    core.set_scroll_offset(
                        viewport_id,
                        nsh_core::Point::new(Points(0.0), Points(250.0)),
                        u32::MAX,
                    );
                    mount.collect(&mut core);
                    assert!(
                        core.measure(last).unwrap().page.y.0 < before,
                        "native scroll updates still reveal later actions"
                    );
                    core.set_scroll_offset(
                        viewport_id,
                        nsh_core::Point::new(Points(0.0), Points(0.0)),
                        u32::MAX,
                    );
                    mount.collect(&mut core);
                }
                let mut ordered = mount.edits.clone();
                ordered.sort_by(|a, b| {
                    core.measure(*a)
                        .unwrap()
                        .page
                        .y
                        .0
                        .total_cmp(&core.measure(*b).unwrap().page.y.0)
                });
                for (index, id) in ordered.iter().enumerate() {
                    let button = core.measure(*id).unwrap();
                    assert!(
                        button.page.x.0 >= 0.0
                            && button.page.x.0 + button.frame.size.width.0 <= 320.1,
                        "actions remain inside narrow bar"
                    );
                    let wrapper = mount.parents[id];
                    let display = mount.parents.get(&wrapper).copied().unwrap_or(wrapper);
                    let bar = mount.parents.get(&display).copied().unwrap_or(display);
                    if count == 1 {
                        continue;
                    }
                    let ordinal = (index + 1).to_string();
                    assert!(
                        mount
                            .texts
                            .iter()
                            .any(|(id, text)| text == &ordinal
                                && mount.parents.get(id) == Some(&bar)),
                        "ordinal {ordinal} matches actual ordered bar"
                    );
                    if index > 0 {
                        assert!(
                            button.page.y.0 > core.measure(ordered[index - 1]).unwrap().page.y.0
                        );
                    }
                }
                let before = ordered.clone();
                let (_, model, _) = FIXTURE.take().unwrap();
                ACTION.set(Some(Box::new(move || {
                    model.update(|m| m.sessions[0].queue.cards.reverse())
                })));
                core.component_event(mount.host, EventKind::Press, &EventPayload::None);
                mount.collect(&mut core);
                ordered.sort_by(|a, b| {
                    core.measure(*a)
                        .unwrap()
                        .page
                        .y
                        .0
                        .total_cmp(&core.measure(*b).unwrap().page.y.0)
                });
                assert_eq!(
                    ordered,
                    before.into_iter().rev().collect::<Vec<_>>(),
                    "reorder moves the same native actions; no duplicate overlays"
                );
                assert_eq!(mount.edits.len(), count);
            }
            STACK_COUNT.set(None);
        }
        assert!((viewport_height(300.0) - 54.0).abs() < 0.01);
        assert!(viewport_height(900.0) <= 3.0 * (dimension::CONTROL_HEIGHT + space::XS));
        assert_eq!(viewport_height(f32::NAN), 0.0);
    }

    #[test]
    fn normal_queue_receipt_progress_is_silent_but_delivery_problems_still_notify() {
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(390.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut mount = StackMount::default();
        mount.collect(&mut core);
        let (_, model, port) = FIXTURE.take().unwrap();
        action(&mut core, mount.host, move || {
            model.update(|m| {
                m.sessions[0].queue.paused = false;
                m.sessions[0].queue.status = UiText::verbatim("");
            })
        });
        mount.collect(&mut core);
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        for _ in 0..2 {
            for id in [
                crate::i18n::SessionsMessage::SessionQueuePending,
                crate::i18n::SessionsMessage::SessionQueueApplied,
            ] {
                action(&mut core, mount.host, move || {
                    model.update(|m| {
                        m.sessions[0].queue.status = UiText::from_ref(id);
                    })
                });
                mount.collect(&mut core);
            }
        }
        assert!(
            TOASTS.with(|toasts| toasts.borrow().is_empty()),
            "normal submission and receipt progress must not interrupt the user"
        );
        for id in [
            crate::i18n::SessionsMessage::SessionQueueUnknown,
            crate::i18n::SessionsMessage::SessionQueueMalformed,
            crate::i18n::SessionsMessage::SessionQueueRefused,
        ] {
            action(&mut core, mount.host, move || {
                model.update(|m| {
                    m.sessions[0].queue.status = UiText::from_ref(id);
                })
            });
            mount.collect(&mut core);
        }
        assert_eq!(
            TOASTS.with(|toasts| toasts.borrow().clone()),
            vec![
                (
                    UiText::from_ref(crate::i18n::SessionsMessage::SessionQueueUnknown),
                    FeedbackLevel::Warning
                ),
                (
                    UiText::from_ref(crate::i18n::SessionsMessage::SessionQueueMalformed),
                    FeedbackLevel::Warning
                ),
                (
                    UiText::from_ref(crate::i18n::SessionsMessage::SessionQueueRefused),
                    FeedbackLevel::Error
                ),
            ]
        );
        action(&mut core, mount.host, move || {
            assert_eq!(
                model.with(|m| m.sessions[0].queue.cards.len()),
                1,
                "silencing feedback must not remove queued content"
            );
        });
        mount.collect(&mut core);
        assert!(
            port.0.borrow().is_empty(),
            "notification policy never changes delivery custody"
        );
    }

    #[test]
    fn queue_diagnostics_only_publish_toast_without_a_layout_slot_or_mutation() {
        TOASTS.with(|toasts| toasts.borrow_mut().clear());
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(390.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut mount = StackMount::default();
        mount.collect(&mut core);
        let (_, model, port) = FIXTURE.take().unwrap();
        ACTION.set(Some(Box::new(move || {
            model.update(|m| {
                m.sessions[0].queue.cards.clear();
                m.sessions[0].queue.paused = false;
                m.sessions[0].queue.status =
                    UiText::from_ref(crate::i18n::SessionsMessage::SessionQueueMalformed);
            })
        })));
        core.component_event(mount.host, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        assert_eq!(
            TOASTS.with(|toasts| toasts.borrow().clone()),
            vec![(
                UiText::from_ref(crate::i18n::SessionsMessage::SessionQueueMalformed),
                FeedbackLevel::Warning
            )]
        );
        let viewport = mount.viewport.expect("queue keeps its retained viewport");
        assert_eq!(
            core.measure(viewport).unwrap().frame.size.height.0,
            0.0,
            "a diagnostic without queue cards reserves no space"
        );
        for width in [320.0, 900.0, 390.0] {
            ACTION.set(Some(Box::new(move || {
                model.update(|m| m.sessions[0].revision += 1)
            })));
            core.component_event(mount.host, EventKind::Press, &EventPayload::None);
            core.set_viewport(Size::new(Points(width), Points(300.0)));
            mount.collect(&mut core);
            assert_eq!(core.measure(viewport).unwrap().frame.size.height.0, 0.0);
        }
        assert_eq!(
            TOASTS.with(|toasts| toasts.borrow().len()),
            1,
            "unrelated publications and resize must not replay feedback"
        );
        ACTION.set(Some(Box::new(move || {
            model.update(|m| {
                m.sessions[0].recovery_status = "recovery receipt".into();
                m.sessions[0].stop.feedback =
                    vec![(UiText::verbatim("Stop failed"), FeedbackLevel::Error)];
                m.sessions[0].permission_timeout = Some("permission timed out".into());
            })
        })));
        core.component_event(mount.host, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        assert_eq!(
            TOASTS.with(|toasts| toasts.borrow().clone()),
            vec![
                (
                    UiText::from_ref(crate::i18n::SessionsMessage::SessionQueueMalformed),
                    FeedbackLevel::Warning
                ),
                (UiText::verbatim("recovery receipt"), FeedbackLevel::Info),
                (UiText::verbatim("Stop failed"), FeedbackLevel::Error),
                (
                    UiText::verbatim("permission timed out"),
                    FeedbackLevel::Info
                ),
            ],
            "new facts publish without replaying an unchanged warning"
        );
        assert!(
            mount.labels.values().all(|label| !label.contains("receipt")
                && !label.contains("Stop failed")
                && !label.contains("timed out")),
            "a toast owns the diagnostic: the composer must mount no icon, label or tooltip for it"
        );
        assert_eq!(core.measure(viewport).unwrap().frame.size.height.0, 0.0);
        ACTION.set(Some(Box::new(move || {
            model.update(|m| m.sessions[0].queue.status = UiText::verbatim(""))
        })));
        core.component_event(mount.host, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        ACTION.set(Some(Box::new(move || {
            model.update(|m| {
                m.sessions[0].queue.status =
                    UiText::from_ref(crate::i18n::SessionsMessage::SessionQueueMalformed);
            })
        })));
        core.component_event(mount.host, EventKind::Press, &EventPayload::None);
        mount.collect(&mut core);
        assert_eq!(
            TOASTS.with(|toasts| toasts.borrow().len()),
            5,
            "clearing feedback rearms a later occurrence"
        );
        assert!(
            port.0.borrow().is_empty(),
            "feedback never emits a queue mutation"
        );
    }

    #[test]
    fn native_attachment_paste_freezes_exact_adopted_source_snapshot_and_connection() {
        use crate::{
            composer::protocol::AttachmentPaste,
            controller::{AttachmentContent, AttachmentView},
        };
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(640.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let host = core
            .commit()
            .unwrap()
            .items
            .into_iter()
            .find_map(|item| match item {
                MountItem::ViewProps { id, props }
                    if props.accessibility.label.as_deref() == Some("engine action") =>
                {
                    Some(id)
                }
                _ => None,
            })
            .unwrap();
        let (composer, model, _) = FIXTURE.take().unwrap();
        action(&mut core, host, move || {
            let proposal = composer.editor_proposal().unwrap();
            let snapshot = EditorSnapshot {
                text: proposal.request.text.clone(),
                selection: Selection::default(),
                editable: true,
            };
            composer.editor_event(&EditorEvent {
                kind: protocol::EventKind::Adopted,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source.clone()),
                authority_request: Some(proposal.authority_request),
                current: snapshot.clone(),
                marked: false,
            });
            let mut paste = AttachmentPaste {
                proposal,
                snapshot,
                files: vec!["file:///tmp/frozen.txt".into()],
                image: None,
                failure: None,
            };
            assert!(composer.attachment_paste_current(&paste));
            paste.snapshot.selection.head = 1;
            assert!(
                !composer.attachment_paste_current(&paste),
                "never retarget a changed native selection"
            );
            paste.snapshot.selection.head = 0;
            paste.proposal.authority_request += 1;
            assert!(
                !composer.attachment_paste_current(&paste),
                "never borrow a later connection"
            );
            model.update(|m| {
                m.sessions[0].composer.attachments.push(AttachmentView {
                    occurrence: 91,
                    name: "bad.pdf".into(),
                    mime_type: String::new(),
                    encoded_bytes: 0,
                    content: AttachmentContent::Failed(UiText::from_ref(
                        crate::i18n::SessionsMessage::ComposerAttachmentBinaryUnsupported,
                    )),
                    preview: None,
                    thumbnail: None,
                })
            });
        });
    }

    #[test]
    fn mounted_native_paste_enters_existing_import_once_and_attachment_failures_only_toast() {
        use crate::{
            composer::protocol::AttachmentPaste,
            controller::{AttachmentContent, AttachmentView},
        };
        PANEL.set(true);
        TOASTS.with(|t| t.borrow_mut().clear());
        let mut core = Core::new(ApproxTextEngine, Size::new(Points(640.0), Points(600.0)));
        core.set_components(nsh_base::registry());
        core.set_content_culling(false);
        core.mount_root(&Root::new::<Fixture>(|| ()));
        let mut native = None;
        let mut host = 0;
        let mut labels = vec![];
        let mut text = vec![];
        for item in core.commit().unwrap().items {
            match item {
                MountItem::Component { id, name } if name.as_ref() == NATIVE_COMPONENT => {
                    native = Some(id)
                }
                MountItem::ViewProps { id, props } => {
                    if let Some(label) = props.accessibility.label {
                        if label.as_ref() == "engine action" {
                            host = id;
                        }
                        labels.push(label.to_string());
                    }
                }
                MountItem::Text { text: value, .. } => text.push(value.text.to_string()),
                _ => {}
            }
        }
        let add = I18n::new(Default::default())
            .tr_ref(crate::i18n::SessionsMessage::ComposerAttachmentAdd, &[]);
        assert_eq!(
            labels.iter().filter(|label| *label == &add).count(),
            1,
            "one paperclip button"
        );
        assert!(!text.iter().any(|text| text == &add
            || text == "Paste attachment"
            || text == "Send"
            || text == "Add message to queue"));
        let (composer, model, port) = FIXTURE.take().unwrap();
        let captured = Rc::new(RefCell::new(None));
        let slot = captured.clone();
        action(&mut core, host, move || {
            let proposal = composer.editor_proposal().unwrap();
            let snapshot = EditorSnapshot {
                text: proposal.request.text.clone(),
                selection: Selection::default(),
                editable: true,
            };
            composer.editor_event(&EditorEvent {
                kind: protocol::EventKind::Adopted,
                request_id: Some(proposal.request.request_id),
                source: Some(proposal.source.clone()),
                authority_request: Some(proposal.authority_request),
                current: snapshot.clone(),
                marked: false,
            });
            *slot.borrow_mut() = Some(AttachmentPaste {
                proposal,
                snapshot,
                files: vec!["file:///tmp/frozen%20source.txt".into()],
                image: Some("data:image/png;base64,later-image-must-not-win".into()),
                failure: None,
            });
        });
        assert!(core.component_event(
            native.unwrap(),
            EventKind::NativeEvent,
            &EventPayload::Native {
                name: "attachmentPaste".into(),
                data: serde_json::to_value(captured.borrow().as_ref().unwrap()).unwrap()
            }
        ));
        core.commit();
        assert_eq!(port.1.borrow().len(), 1);
        assert!(
            port.1.borrow()[0].sources
                == vec![crate::controller::AttachmentSource::Path(
                    "/tmp/frozen source.txt".into()
                )]
        );
        assert!(TOASTS.with(|t| t.borrow().is_empty()));
        let updates = model;
        action(&mut core, host, move || {
            updates.update(|m| {
                m.sessions[0].composer.attachments.push(AttachmentView {
                    occurrence: 91,
                    name: "bad.pdf".into(),
                    mime_type: String::new(),
                    encoded_bytes: 0,
                    content: AttachmentContent::Failed(UiText::from_ref(
                        crate::i18n::SessionsMessage::ComposerAttachmentBinaryUnsupported,
                    )),
                    preview: None,
                    thumbnail: None,
                })
            })
        });
        assert_eq!(TOASTS.with(|t| t.borrow().len()), 1);
        // A fresh model publication and resize do not replay the failed occurrence.
        action(&mut core, host, move || {
            updates.update(|m| m.sessions[0].revision += 1)
        });
        core.set_viewport(Size::new(Points(390.0), Points(300.0)));
        let mut inline_error = false;
        if let Some(batch) = core.commit() {
            for item in batch.items {
                if let MountItem::Text { text, .. } = item {
                    inline_error |= text.text.contains("Only UTF-8")
                        || text.text.contains("Attachment unavailable");
                }
            }
        }
        assert_eq!(TOASTS.with(|t| t.borrow().len()), 1);
        assert!(
            !inline_error,
            "attachment error must not own composer text height"
        );
        ACTION.set(Some(Box::new(move || {
            updates.update(|m| {
                for occurrence in 92..=94 {
                    m.sessions[0].composer.attachments.push(AttachmentView {
                        occurrence,
                        name: format!("very-long-filename-{occurrence}.txt"),
                        mime_type: "text/plain".into(),
                        encoded_bytes: 20,
                        content: AttachmentContent::Loading,
                        preview: None,
                        thumbnail: None,
                    });
                }
            })
        })));
        core.component_event(host, EventKind::Press, &EventPayload::None);
        let mut tiles = Vec::new();
        let mut new_native = false;
        for _ in 0..4 {
            if let Some(batch) = core.commit() {
                for item in batch.items {
                    match item {
                        MountItem::ViewProps { id, props }
                            if props.test_id.as_deref() == Some("composer-attachment-tile") =>
                        {
                            tiles.push(id)
                        }
                        MountItem::Component { name, .. } if name.as_ref() == NATIVE_COMPONENT => {
                            new_native = true
                        }
                        _ => {}
                    }
                }
            }
        }
        assert_eq!(
            tiles.len(),
            3,
            "three additional native tiles, not filename rows"
        );
        assert!(
            !new_native,
            "adding/removing media never remounts the editor"
        );
        let native_rect = core.measure(native.unwrap()).unwrap();
        let first_y = core.measure(tiles[0]).unwrap().page.y.0;
        for tile in tiles {
            let tile = core.measure(tile).unwrap();
            assert_eq!(
                tile.frame.size.width.0,
                crate::style::dimension::COMPOSER_ATTACHMENT_TILE
            );
            assert_eq!(
                tile.frame.size.height.0,
                crate::style::dimension::COMPOSER_ATTACHMENT_TILE
            );
            assert!(
                (tile.page.y.0 - first_y).abs() < 0.2,
                "one horizontal scroll row"
            );
            assert!(
                tile.page.y.0 + tile.frame.size.height.0 <= native_rect.page.y.0,
                "media is above text input"
            );
        }
        PANEL.set(false);
    }
}
