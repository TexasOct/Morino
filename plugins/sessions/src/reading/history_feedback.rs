//! History feedback is outside the transcript extent to keep prepend geometry stable.

use std::time::Duration;

use crate::message::style::typography::TOOL_META;
use morino_ui_kit::{
    self as ui_kit,
    badge::BadgeTone,
    button::{ButtonSize, ButtonTone},
    style::{self, ColorRole, ModernStyled, space},
};
use nsh_core::{element::timer, prelude::*};

use crate::reading::transcript::{HistoryLoad, PagingFeedback};

pub fn history_feedback(feedback: PagingFeedback) -> impl IntoElement {
    let PagingFeedback {
        status,
        has_earlier,
        detached,
        local_failure,
        at_start,
        retry,
        copy,
    } = feedback;
    let owner = Owner::current();
    let read_status = move || status.and_then(|status| status.try_get().flatten());
    let pending = computed(move || {
        at_start.try_get() == Some(true)
            && read_status().is_some_and(|status| status.load.is_loading_earlier())
    });
    // This overlay is a sibling of the scroll, not part of its extent. Fast
    // reads have no visual loading flash. Ending a request disposes its delay.
    let earlier = view()
        .absolute()
        .pointer_events(PointerEvents::BoxNone)
        .top(px(space::SM))
        .left(px(0.0))
        .right(px(0.0))
        .flex_row()
        .justify_center()
        .child(when(
            move || pending.try_get() == Some(true),
            move || {
                let visible = signal(false);
                spawn(async move {
                    timer(Duration::from_millis(300)).await;
                    visible.try_set(true);
                });
                when(
                    move || visible.try_get() == Some(true),
                    move || {
                        ui_kit::badge::pill(BadgeTone::Neutral)
                            .h(px(26.0))
                            .py(px(0.0))
                            .justify_center()
                            .pointer_events(PointerEvents::None)
                            .bg(style::color(ColorRole::Overlay))
                            .shadow_sm()
                            .accessible(true)
                            .role(AccessibilityRole::Progressbar)
                            .label(move || {
                                copy.with(|i18n| {
                                    i18n.borrow_mut().tr_ref(
                                        crate::i18n::SessionsMessage::SessionHistoryLoading,
                                        &[],
                                    )
                                })
                            })
                            .child(
                                style::wave_dots(3.8, 12.0, || true)
                                    .accessibility_elements_hidden(true),
                            )
                    },
                )
            },
        ))
        // Failure is actionable, but does not auto-retry on every wheel tick.
        // A refused admission never reaches the pager's load status, so the
        // local failure scope stands in for it without touching the lane.
        .child(when(
            move || {
                at_start.try_get() == Some(true)
                    && has_earlier.and_then(|has| has.try_get()) == Some(true)
                    && pending.try_get() == Some(false)
                    && earlier_failed(local_failure, || {
                        read_status()
                            .is_some_and(|status| matches!(status.load, HistoryLoad::Failed(_)))
                    })
            },
            move || {
                let retry = retry.clone();
                ui_kit::button::pill_button(ButtonTone::Secondary, ButtonSize::Compact)
                    .h(px(26.0))
                    .px(px(space::MD))
                    .gap(px(space::XS + 2.0))
                    .bg(style::color(ColorRole::Overlay))
                    .shadow_sm()
                    .text_color(style::color(ColorRole::Body))
                    .modern_type(TOOL_META)
                    .hover(|s| s.bg(style::color(ColorRole::Raised)))
                    .active(|s| s.bg(style::color(ColorRole::Hover)))
                    .on_press(move || {
                        if owner.is_live() {
                            retry();
                        }
                    })
                    .child(
                        style::icon("refresh-cw")
                            .w(px(12.0))
                            .h(px(12.0))
                            .text_color(style::color(ColorRole::Warning))
                            .accessibility_elements_hidden(true),
                    )
                    .child(
                        text(move || {
                            copy.with(|i18n| {
                                i18n.borrow_mut()
                                    .tr_ref(crate::i18n::SessionsMessage::SessionHistoryFailed, &[])
                            })
                        })
                        .modern_type(TOOL_META)
                        .text_color(style::color(ColorRole::Body)),
                    )
            },
        ));
    view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(earlier)
        .child(when(
            move || detached.and_then(|value| value.try_get()) == Some(true),
            move || {
                view()
                    .absolute()
                    .top(px(space::SM + 30.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .flex_row()
                    .justify_center()
                    .pointer_events(PointerEvents::None)
                    .child(
                        ui_kit::badge::pill(BadgeTone::Warning).child(
                            text(move || {
                                copy.with(|i18n| {
                                    i18n.borrow_mut().tr_ref(
                                        crate::i18n::SessionsMessage::SessionHistoryGap,
                                        &[],
                                    )
                                })
                            })
                            .text_color(style::color(ColorRole::Body))
                            .modern_type(TOOL_META),
                        ),
                    )
            },
        ))
}

fn earlier_failed(local_failure: Memo<bool>, remote_failed: impl FnOnce() -> bool) -> bool {
    // A queued region update can outlive the keyed row supplying this memo.
    // Do not fall back to the remote status once that reading has retired.
    local_failure
        .try_get()
        .is_some_and(|failed| failed || remote_failed())
}

#[cfg(test)]
mod tests {
    use nsh_core::element::reactive::{Runtime, create_root};

    use super::*;

    #[test]
    fn failure_binding_ignores_retired_reading_in_same_batch() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        for retire_first in [false, true] {
            let (binding, (reading, remote, failed)) = create_root(|| {
                let (reading, local) = create_root(|| computed(|| false));
                let remote = signal(false);
                let failed = computed(move || earlier_failed(local, || remote.get()));
                assert!(!failed.get());
                remote.set(true);
                assert!(failed.get(), "a live reading still tracks the pager");
                (reading, remote, failed)
            });
            batch(|| {
                if retire_first {
                    reading.dispose();
                    remote.set(false);
                } else {
                    remote.set(false);
                    reading.dispose();
                }
            });
            assert!(!failed.get());
            remote.set(true);
            assert!(!failed.get(), "a retired reading cannot show a retry");
            binding.dispose();
        }
    }
}
