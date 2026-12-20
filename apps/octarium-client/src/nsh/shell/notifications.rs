//! Window-scoped toast presentation. The host injects the current rows and timing policy.
use std::{cell::RefCell, collections::VecDeque, hash::Hash, rc::Rc, time::Duration};

use nsh_base::{
    Anchor, SwipeDirection, ToastManager, ToastMotion, ToastOptions, ToastStackState,
    ToastTransitionStatus, toast, toast_stack,
};
use nsh_core::{PointerEvents, prelude::*};
use octarium_i18n::{I18n, message::UiText};
use octarium_ui_kit::{
    design::FeedbackLevel,
    style::{self, ModernStyled, space},
};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToastId {
    Message(u64),
}

pub type FeedbackObserver = Rc<dyn Fn(FeedbackLevel, bool)>;

#[derive(Clone, Copy)]
pub struct WindowNotifications {
    pub manager: Stored<ToastManager<ToastId, ToastContent>>,
    revision: Signal<u64>,
    pending: Stored<RefCell<VecDeque<(UiText, FeedbackLevel)>>>,
    observer: Stored<Option<FeedbackObserver>>,
}

impl Default for WindowNotifications {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowNotifications {
    pub fn new() -> Self {
        Self {
            manager: stored(ToastManager::new(ToastMotion::sonner())),
            revision: signal(0),
            pending: stored(RefCell::new(VecDeque::new())),
            observer: stored(None),
        }
    }

    pub fn with_observer(observer: FeedbackObserver) -> Self {
        Self {
            manager: stored(ToastManager::new(ToastMotion::sonner())),
            revision: signal(0),
            pending: stored(RefCell::new(VecDeque::new())),
            observer: stored(Some(observer)),
        }
    }

    pub fn publish_at(self, message: UiText, level: FeedbackLevel) {
        if message.is_empty() {
            return;
        }
        let duplicate = self.manager.with(|m| {
            m.iter().any(|(id, content, _)| {
                matches!(id, ToastId::Message(_))
                    && content.level == level
                    && content.message == message
            })
        }) || self.pending.with(|pending| {
            pending
                .borrow()
                .iter()
                .any(|(queued_message, queued_level)| {
                    *queued_level == level && *queued_message == message
                })
        });
        if duplicate {
            return;
        }
        let queued = self.manager.with(|m| {
            m.iter()
                .filter(|(id, _, _)| matches!(id, ToastId::Message(_)))
                .count()
                >= 3
        });
        self.observer.with(|observer| {
            if let Some(observe) = observer {
                observe(level, queued);
            }
        });
        self.pending
            .with(|pending| pending.borrow_mut().push_back((message, level)));
        self.flush_pending();
    }

    /// Publish when the reactive owner backing this window host is still alive.
    pub fn try_publish_at(self, message: UiText, level: FeedbackLevel) {
        if untracked(|| self.revision.try_get()).is_some() {
            self.publish_at(message, level);
        }
    }

    pub fn flush_pending(self) -> bool {
        let mut changed = false;
        let mut revision = self.revision.get_untracked();
        self.manager.with(|manager| {
            while manager
                .iter()
                .filter(|(id, _, _)| matches!(id, ToastId::Message(_)))
                .count()
                < 3
            {
                let Some((message, level)) = self
                    .pending
                    .with(|pending| pending.borrow_mut().pop_front())
                else {
                    break;
                };
                changed = true;
                revision = revision.wrapping_add(1);
                manager.push(
                    ToastId::Message(revision),
                    ToastContent { level, message },
                    ToastOptions::timeout(Some(Duration::from_secs(5))),
                    nsh_core::time::now(),
                );
            }
        });
        // Publishing is synchronous: release the manager borrow before host
        // effects read it to refresh overlays and native occlusion.
        if changed {
            self.revision.set(revision);
        }
        changed
    }

    pub fn host(self, copy: ReadSignal<Rc<RefCell<I18n>>>) -> impl IntoElement {
        let manager = self.manager;
        host(
            self.revision,
            copy,
            move || {
                manager.with(|m| {
                    let recent = m.visible(3).map(|(id, _, _)| *id).collect::<Vec<_>>();
                    m.iter()
                        .filter(|(id, _, _)| recent.contains(id))
                        .map(|(id, content, phase)| (*id, content.clone(), phase))
                        .collect()
                })
            },
            move |paused| {
                let changed = manager.with(|m| m.advance(nsh_core::time::now(), paused).changed);
                let delivered = self.flush_pending();
                changed || delivered
            },
            move |id| {
                manager.with(|m| m.dismiss(&id, nsh_core::time::now()));
            },
        )
    }
}

#[derive(Clone, PartialEq)]
pub struct ToastContent {
    pub level: FeedbackLevel,
    pub message: UiText,
}

/// Mount one stack in the current window. Deliver rows in paint order; `tick`
/// advances the host queue, returning whether the stack needs a new snapshot.
pub fn host<K: Copy + Eq + Hash + 'static>(
    revision: Signal<u64>,
    copy: ReadSignal<Rc<RefCell<I18n>>>,
    rows: impl Fn() -> Vec<(K, ToastContent, ToastTransitionStatus)> + 'static,
    tick: impl Fn(bool) -> bool + 'static,
    dismiss: impl Fn(K) + Clone + 'static,
) -> impl IntoElement {
    let shown = signal(Vec::new());
    let lease = octarium_ui_kit::occlusion::Lease::focus_only();
    effect(move || lease.set(shown.with(|items| !items.is_empty())));
    let state = ToastStackState::new();
    let regional = use_context::<octarium_ui_kit::occlusion::CoverageObserver>().is_some();
    let hovered = signal(false);
    // Retain authored text; even already-mounted toasts follow locale changes.
    let render = move |text: &UiText| copy.with(|i18n| i18n.borrow_mut().render(text));
    let rows = stored(rows);
    let sync = move || shown.set(rows.with(|rows| rows()));
    effect(move || {
        revision.get();
        sync();
    });
    set_interval(Duration::from_millis(50), move || {
        if tick(if regional {
            hovered.get()
        } else {
            state.is_expanded()
        }) {
            sync();
        }
    });
    // Anchor to the window content, not to a popup coordinate that can flip
    // or be resolved against the invisible application root.
    view()
        .test_id("global-toast-host")
        .absolute()
        .left(px(space::LG))
        .right(px(space::LG))
        .bottom(move || {
            let safe = safe_area().bottom.0;
            let kb = keyboard_height().0;
            let compact = octarium_ui_kit::style::is_mobile_layout();
            let base = if compact { 90.0 } else { space::LG };
            px(base + kb.max(safe))
        })
        .z_index(60)
        .flex_row()
        .justify_end()
        .pointer_events(PointerEvents::BoxNone)
        .child({
            let dismiss = dismiss.clone();
            let items = each(
                shown,
                |(id, _, _)| *id,
                move |item, _| {
                    let dismiss = dismiss.clone();
                    toast()
                        .transition_status(move || item.get().2)
                        .accessibility_label(move || {
                            let content = item.get().1;
                            Some(
                                format!("{}: {}", content.level.label(), render(&content.message))
                                    .into(),
                            )
                        })
                        .swipe_direction(move || Some(SwipeDirection::Right))
                        .on_dismiss_request(move || {
                            dismiss(item.get().0);
                            sync();
                        })
                        .modern_overlay_card()
                        .p(px(space::MD))
                        .flex_col()
                        .gap(px(space::SM))
                        .border_color(move || style::color(item.get().1.level.color()))
                        .child(
                            view()
                                .flex_row()
                                .items_start()
                                .gap(px(space::SM))
                                .child(dynamic(move || {
                                    let level = item.get().1.level;
                                    style::icon(level.icon())
                                        .test_id(match level {
                                            FeedbackLevel::Error => "toast-level-error",
                                            FeedbackLevel::Warning => "toast-level-warning",
                                            FeedbackLevel::Info => "toast-level-info",
                                        })
                                        .w(px(18.0))
                                        .h(px(18.0))
                                        .flex_none()
                                        .text_color(style::color(level.color()))
                                }))
                                .child(
                                    text(move || render(&item.get().1.message))
                                        .flex_1()
                                        .min_w(px(0.0)),
                                ),
                        )
                },
            );
            if regional {
                // NSH's stock stack animates with private transforms, which
                // ElementRef measurements cannot observe. Keep GPUI's real
                // input/paint coverage identical to this normal-flow column.
                view()
                    .element_ref(&octarium_ui_kit::occlusion::region(move || {
                        shown.with(|items| !items.is_empty())
                    }))
                    .flex_col()
                    .gap(px(space::SM))
                    .w(px(340.0))
                    .max_w(percentage(1.0))
                    .on_mouse_enter(move |_: &MouseEvent| {
                        hovered.set(true);
                    })
                    .on_mouse_leave(move |_: &MouseEvent| {
                        hovered.set(false);
                    })
                    .child(items)
                    .into_element()
            } else {
                toast_stack()
                    .placement(Anchor::BottomRight)
                    .state(state)
                    .close_on_escape(false)
                    .w(px(340.0))
                    .max_w(percentage(1.0))
                    .child(items)
                    .into_element()
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use octarium_i18n::message::MessageId;

    #[test]
    fn publish_at_deduplicates_identical_visible_and_pending_toasts() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let notifications = WindowNotifications::new();
        let same = UiText::message(MessageId::RequestErrorDisconnected);
        notifications.publish_at(same.clone(), FeedbackLevel::Error);
        notifications.publish_at(same.clone(), FeedbackLevel::Error);
        let count = notifications.manager.with(|m| {
            m.iter()
                .filter(|(id, _, _)| matches!(id, ToastId::Message(_)))
                .count()
        });
        assert_eq!(count, 1);

        let a = UiText::verbatim("Error A");
        let b = UiText::verbatim("Error B");
        let c = UiText::verbatim("Error C");
        notifications.publish_at(a, FeedbackLevel::Error);
        notifications.publish_at(b, FeedbackLevel::Error);
        notifications.publish_at(c.clone(), FeedbackLevel::Error);
        notifications.publish_at(c, FeedbackLevel::Error);
        let visible_count = notifications.manager.with(|m| {
            m.iter()
                .filter(|(id, _, _)| matches!(id, ToastId::Message(_)))
                .count()
        });
        assert_eq!(visible_count, 3);
        let pending_count = notifications.pending.with(|p| p.borrow().len());
        assert_eq!(pending_count, 1);
    }
}
