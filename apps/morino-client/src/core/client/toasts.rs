//! Window-scoped toast queue. The host injects the current rows and timing policy.
use std::{cell::RefCell, collections::VecDeque, hash::Hash, rc::Rc, time::Duration};

use morino_i18n::message::UiText;
use morino_ui_kit::design::FeedbackLevel;
use nsh_base::{ToastManager, ToastMotion, ToastOptions};
use nsh_core::prelude::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToastId {
    Message(u64),
}

pub type FeedbackObserver = Rc<dyn Fn(FeedbackLevel, bool)>;

#[derive(Clone, Copy)]
pub struct WindowToasts {
    pub manager: Stored<ToastManager<ToastId, ToastContent>>,
    revision: Signal<u64>,
    pending: Stored<RefCell<VecDeque<(UiText, FeedbackLevel)>>>,
    observer: Stored<Option<FeedbackObserver>>,
}

impl Default for WindowToasts {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowToasts {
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
            untracked(|| self.revision.set(revision));
        }
        changed
    }
}

#[derive(Clone, PartialEq)]
pub struct ToastContent {
    pub level: FeedbackLevel,
    pub message: UiText,
}

#[cfg(test)]
mod tests {
    use morino_i18n::message::MessageId;

    use super::*;

    #[test]
    fn publish_at_deduplicates_identical_visible_and_pending_toasts() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let toasts = WindowToasts::new();
        let same = UiText::message(MessageId::RequestErrorDisconnected);
        toasts.publish_at(same.clone(), FeedbackLevel::Error);
        toasts.publish_at(same.clone(), FeedbackLevel::Error);
        let count = toasts.manager.with(|m| {
            m.iter()
                .filter(|(id, _, _)| matches!(id, ToastId::Message(_)))
                .count()
        });
        assert_eq!(count, 1);

        let a = UiText::verbatim("Error A");
        let b = UiText::verbatim("Error B");
        let c = UiText::verbatim("Error C");
        toasts.publish_at(a, FeedbackLevel::Error);
        toasts.publish_at(b, FeedbackLevel::Error);
        toasts.publish_at(c.clone(), FeedbackLevel::Error);
        toasts.publish_at(c, FeedbackLevel::Error);
        let visible_count = toasts.manager.with(|m| {
            m.iter()
                .filter(|(id, _, _)| matches!(id, ToastId::Message(_)))
                .count()
        });
        assert_eq!(visible_count, 3);
        let pending_count = toasts.pending.with(|p| p.borrow().len());
        assert_eq!(pending_count, 1);
    }
}
