//! Retains a single explicit focus intent above the mounted terminal hosts.
use nsh_core::prelude::*;

use super::{Handoff, Instant, PopupStatus};

#[derive(Clone, PartialEq)]
struct Intent<Capture, Exit> {
    target: u64,
    capture: Capture,
    handoff: Handoff<Exit>,
}

pub struct WindowFocus<Capture: 'static, Exit: 'static> {
    intent: Signal<Option<Intent<Capture, Exit>>>,
    blocked: Signal<bool>,
}

impl<Capture, Exit> Copy for WindowFocus<Capture, Exit> {}

impl<Capture, Exit> Clone for WindowFocus<Capture, Exit> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<Capture: Clone + PartialEq, Exit: Clone + PartialEq> Default for WindowFocus<Capture, Exit> {
    fn default() -> Self {
        Self {
            intent: signal(None),
            blocked: signal(false),
        }
    }
}

impl<Capture: Clone + PartialEq, Exit: Clone + PartialEq> WindowFocus<Capture, Exit> {
    pub fn request(&self, target: u64, capture: impl FnOnce() -> Option<Capture>) {
        if !self.blocked.get_untracked() {
            self.arm(target, Handoff::ready(Instant::now()), capture);
        }
    }

    pub fn request_after_popup(
        &self,
        target: u64,
        exit: Exit,
        popup_status: impl FnOnce(&Exit) -> PopupStatus,
        navigation_blocked: bool,
        capture: impl FnOnce() -> Option<Capture>,
    ) {
        if !navigation_blocked && let Some(handoff) = Handoff::after_popup(exit, popup_status) {
            self.arm(target, handoff, capture);
        }
    }

    fn arm(&self, target: u64, handoff: Handoff<Exit>, capture: impl FnOnce() -> Option<Capture>) {
        if let Some(capture) = capture() {
            self.intent.set(Some(Intent {
                target,
                capture,
                handoff,
            }));
        }
    }

    pub fn update_blockers(
        &self,
        blocked: bool,
        other: impl FnOnce() -> bool,
        popup_status: impl FnOnce(&Exit) -> PopupStatus,
    ) {
        self.blocked.set(blocked);
        if let Some(mut intent) = self.intent.get() {
            intent.handoff.update_blockers(blocked, other, popup_status);
            if !intent.handoff.pending() {
                self.cancel();
            }
        }
    }

    pub fn cancel(&self) {
        self.intent.set(None);
    }

    pub fn poll(
        &self,
        target: u64,
        visible: bool,
        popup_status: impl FnOnce(&Exit) -> PopupStatus,
        current: impl FnOnce(&Capture) -> bool,
        restore: impl FnOnce(&Capture) -> Option<bool>,
    ) {
        let Some(mut intent) = self
            .intent
            .get_untracked()
            .filter(|intent| intent.target == target)
        else {
            return;
        };
        if !current(&intent.capture) {
            self.cancel();
            return;
        }
        let before = intent.handoff.clone();
        let attempt = intent.handoff.poll(
            Instant::now(),
            visible,
            self.blocked.get_untracked(),
            popup_status,
        );
        if !intent.handoff.pending() {
            self.cancel();
        }
        if !attempt {
            return;
        }
        if intent.handoff != before {
            // Publish release before attempting native focus so reentrant
            // blocker changes read the ready intent.
            self.intent.set(Some(intent.clone()));
            if self.blocked.get_untracked() {
                self.cancel();
                return;
            }
        }
        if let Some(observed) = restore(&intent.capture) {
            intent.handoff.acknowledge(observed);
            if !intent.handoff.pending() {
                self.cancel();
            }
        } else {
            self.cancel();
        }
    }

    #[cfg(feature = "test-support")]
    pub fn pending_for_test(&self) -> bool {
        self.intent.with_untracked(Option::is_some)
    }

    #[cfg(feature = "test-support")]
    pub fn blocked_for_test(&self) -> bool {
        self.blocked.get_untracked()
    }
}
