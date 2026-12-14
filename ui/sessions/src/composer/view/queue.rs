//! Compact authoritative queue stack. Keys/receipts and commands stay worker-owned.
use nsh_core::prelude::*;
use octarium_api::commands::QueueItemAction;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_theme::{
    design::FeedbackLevel,
    style::{self, ColorRole, ModernStyled, dimension, space, typography},
};

use super::{Translations, tr};
use crate::{
    composer::state::Composer,
    controller::{QueueCard, StopTarget},
};

#[derive(Clone, PartialEq)]
struct Capture {
    target: Option<StopTarget>,
    card: QueueCard,
    steering: bool,
    ordinal: usize,
}

fn viewport_height(available: f32) -> f32 {
    if !available.is_finite() || available <= 0.0 {
        return 0.0;
    }
    // Three natural bars on a roomy pane, internal scroll beyond that. Short
    // panes spend at most 18% on queue previews, not a fourth large card.
    (available * 0.18)
        .min(dimension::QUEUE_MAX)
        .min((dimension::CONTROL_HEIGHT + space::XS) * 3.0)
}
type Notice = (UiText, FeedbackLevel);

fn diagnostics(row: &crate::reading::row::SessionRow) -> Vec<Notice> {
    let mut result = Vec::new();
    // Pending/applied receipts are ordinary delivery progress, not feedback.
    let queue_level = match &row.queue.status {
        UiText::Message {
            id: MessageId::SessionQueueRefused,
            ..
        } => Some(FeedbackLevel::Error),
        UiText::Message {
            id:
                MessageId::SessionQueueUnknown
                | MessageId::SessionQueueMalformed
                | MessageId::SessionQueueLegacyProof,
            ..
        } => Some(FeedbackLevel::Warning),
        _ => None,
    };
    if let Some(level) = queue_level {
        result.push((row.queue.status.clone(), level));
    }
    if row.queue.paused {
        result.push((
            UiText::message(MessageId::SessionQueuePaused),
            FeedbackLevel::Warning,
        ));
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
    let rows = computed(move || {
        current
            .get()
            .map(|row| {
                row.queue
                    .cards
                    .iter()
                    .cloned()
                    .enumerate()
                    .map(|(i, card)| Capture {
                        target: row.queue.target.clone(),
                        card,
                        steering: row.queue.steering,
                        ordinal: i + 1,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    let notify = use_context::<super::ComposerFeedback>();
    let last: std::cell::RefCell<Option<(octarium_api::SessionKey, Vec<Notice>)>> =
        std::cell::RefCell::new(None);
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
    let render = state;
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .flex_none()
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
                        .gap(px(space::XS))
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
                                view()
                                    .flex_row()
                                    .items_center()
                                    .w_full()
                                    .min_w(px(0.0))
                                    .min_h(px(dimension::CONTROL_HEIGHT))
                                    .gap(px(space::XXS))
                                    // Align the ordinal with the composer's leading inset and
                                    // the last action with the toolbar's trailing edge.
                                    .pl(px(dimension::COMPOSER_HINT_INSET_X))
                                    .pr(px(dimension::COMPOSER_TOOLBAR_INSET_X + dimension::BORDER))
                                    .rounded(px(style::shape::INPUT))
                                    .bg(style::color(ColorRole::Composer))
                                    .hover(|s| s.bg(style::color(ColorRole::Hover)))
                                    .test_id("session-queue-row")
                                    .child(
                                        text(move || capture.get().ordinal.to_string())
                                            .modern_type(typography::COMPOSER_HINT)
                                            .text_color(style::color(ColorRole::Quiet))
                                            .text_center()
                                            .w(px(space::LG))
                                            .mr(px(space::XXS))
                                            .flex_none(),
                                    )
                                    .child(
                                        text(move || capture.get().card.text)
                                            .modern_type(typography::COMPOSER_PICKER)
                                            .text_color(style::color(ColorRole::Body))
                                            .mr(px(space::XS))
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .truncate(),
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
                                                .text_color(style::color(ColorRole::Muted))
                                                .child(
                                                    style::icon("image")
                                                        .w(px(dimension::COMPOSER_PICKER_ICON))
                                                        .h(px(dimension::COMPOSER_PICKER_ICON)),
                                                )
                                                .child(
                                                    text(move || {
                                                        capture.get().card.image_count.to_string()
                                                    })
                                                    .modern_type(typography::SECONDARY),
                                                )
                                        },
                                    ))
                                    .child(
                                        action(
                                            render.clone(),
                                            initial.clone(),
                                            QueueItemAction::Edit,
                                            MessageId::SessionQueueEdit,
                                            copy,
                                        )
                                        .style_when(
                                            move || !capture.get().card.mutable,
                                            |s| s.hidden(),
                                        ),
                                    )
                                    .child(
                                        action(
                                            render.clone(),
                                            initial.clone(),
                                            QueueItemAction::Delete,
                                            MessageId::SessionQueueDelete,
                                            copy,
                                        )
                                        .style_when(
                                            move || !capture.get().card.mutable,
                                            |s| s.hidden(),
                                        ),
                                    )
                                    .child(
                                        action(
                                            render.clone(),
                                            initial.clone(),
                                            QueueItemAction::Priority,
                                            if initial.steering {
                                                MessageId::SessionQueuePriority
                                            } else {
                                                MessageId::SessionQueueFollowUpPriority
                                            },
                                            copy,
                                        )
                                        .style_when(
                                            move || !capture.get().card.priority,
                                            |s| s.hidden(),
                                        ),
                                    )
                                    .child(
                                        action(
                                            render.clone(),
                                            initial,
                                            QueueItemAction::Resume,
                                            MessageId::SessionQueueResume,
                                            copy,
                                        )
                                        .style_when(
                                            move || !capture.get().card.resume,
                                            |s| s.hidden(),
                                        ),
                                    )
                                    .child(when(
                                        move || !capture.get().card.mutable,
                                        move || {
                                            style::icon("pause")
                                                .w(px(dimension::COMPOSER_PICKER_ICON))
                                                .h(px(dimension::COMPOSER_PICKER_ICON))
                                                .text_color(style::color(ColorRole::Muted))
                                        },
                                    ))
                            },
                        )),
                ),
        )
        .style_when(move || rows.with(Vec::is_empty), |s| s.hidden())
}
fn action(
    state: Composer,
    capture: Capture,
    action: QueueItemAction,
    label: MessageId,
    copy: Translations,
) -> nsh_core::element::View {
    let gate = state.clone();
    let enabled = capture.clone();
    let avail_gate = state.clone();
    let avail_capture = capture.clone();
    view()
        .flex_none()
        .tooltip(octarium_ui_component::menu::tooltip(move || {
            tr(copy, label, &[])
        }))
        .child(
            octarium_ui_component::button::icon_button(
                octarium_ui_component::button::ButtonTone::Ghost,
                octarium_ui_component::button::ButtonSize::Compact,
                match action {
                    QueueItemAction::Edit => "pencil",
                    QueueItemAction::Delete => "trash",
                    QueueItemAction::Priority => "arrow-up",
                    QueueItemAction::Resume => "arrow-right",
                },
            )
            .w(px(dimension::USER_MESSAGE_METADATA_HEIGHT))
            .h(px(dimension::CONTROL_HEIGHT))
            .accessibility_label(move || Some(tr(copy, label, &[]).into()))
            .disabled_style(move |s| {
                s.opacity(move || {
                    style::availability_opacity(
                        avail_capture.target.as_ref().is_none_or(|target| {
                            avail_gate.queue_unavailable(target, &avail_capture.card.item, action)
                        }),
                        1.0,
                    )
                })
            })
            .disabled(move || {
                enabled
                    .target
                    .as_ref()
                    .is_none_or(|target| gate.queue_disabled(target, &enabled.card.item, action))
            })
            .on_press(move || {
                if let Some(target) = &capture.target {
                    state.change_queue_item(target.clone(), capture.card.item.clone(), action);
                }
            }),
        )
}
#[cfg(test)]
mod tests;
