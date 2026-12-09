//! One window Toast service. Transient messages expire; persistent recovery
//! remains actionable until settled. Close Unknown/Failed stays in its Dialog.
use std::{cell::RefCell, ops::Deref, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::{I18n, message::UiText};
use octarium_ui_theme::design::FeedbackLevel;
use octarium_ui_window::notifications::WindowNotifications;

#[cfg(test)]
pub(super) use octarium_ui_window::notifications::ToastId;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy)]
pub(crate) struct Notifications(WindowNotifications);

impl Deref for Notifications {
    type Target = WindowNotifications;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Notifications {
    pub(crate) fn new() -> Self {
        Self(WindowNotifications::with_observer(Rc::new(
            |level, queued| {
                crate::logging::ui_feedback(level, queued);
            },
        )))
    }

    pub(crate) fn observe_error(self, error: impl Fn() -> Option<String> + 'static) {
        self.0.observe_error(error);
    }

    pub(crate) fn publish_at(self, message: UiText, level: FeedbackLevel) {
        self.0.publish_at(message, level);
    }

    #[cfg(test)]
    pub(crate) fn publish(self, message: UiText) {
        self.0.publish(message);
    }

    pub(crate) fn host(self, copy: ReadSignal<Rc<RefCell<I18n>>>) -> impl IntoElement {
        self.0.host(copy)
    }
}
