//! Retains a single explicit focus intent above the mounted terminal hosts.
use nsh_core::prelude::*;
use octarium_ui_theme::occlusion::PopupExit;

use super::{Capture, Handoff, Instant, popup_status};

#[derive(Clone, PartialEq)]
struct Intent {
    target: u64,
    capture: Capture,
    handoff: Handoff<PopupExit>,
}

/// The one focus intent the window retains above its terminal hosts.
///
/// The capture and the popup witness are both crate-owned types, so the window
/// only supplies facts and callbacks and never names the intent's shape.
pub struct WindowFocus {
    intent: Signal<Option<Intent>>,
    blocked: Signal<bool>,
}

impl Copy for WindowFocus {}

impl Clone for WindowFocus {
    fn clone(&self) -> Self {
        *self
    }
}

impl Default for WindowFocus {
    fn default() -> Self {
        Self {
            intent: signal(None),
            blocked: signal(false),
        }
    }
}

impl WindowFocus {
    pub fn request(&self, target: u64, capture: impl FnOnce() -> Option<Capture>) {
        if !self.blocked.get_untracked() {
            self.arm(target, Handoff::ready(Instant::now()), capture);
        }
    }

    pub fn request_after_popup(
        &self,
        target: u64,
        exit: PopupExit,
        navigation_blocked: bool,
        capture: impl FnOnce() -> Option<Capture>,
    ) {
        if !navigation_blocked && let Some(handoff) = Handoff::after_popup(exit, popup_status) {
            self.arm(target, handoff, capture);
        }
    }

    fn arm(
        &self,
        target: u64,
        handoff: Handoff<PopupExit>,
        capture: impl FnOnce() -> Option<Capture>,
    ) {
        if let Some(capture) = capture() {
            self.intent.set(Some(Intent {
                target,
                capture,
                handoff,
            }));
        }
    }

    pub fn update_blockers(&self, blocked: bool, other: impl FnOnce() -> bool) {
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
