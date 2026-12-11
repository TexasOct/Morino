//! Retains a single explicit focus intent above the mounted terminal hosts.
use nsh_core::prelude::*;
use octarium_ui_theme::occlusion::PopupExit;

use super::{Capture, Handoff, Instant, popup_status};

/// How far a retained focus intent has got.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FocusProgress {
    /// The intent still has work for a later frame.
    Pending,
    /// The intent was acknowledged or cancelled.
    Settled,
}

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
        current: impl Fn(&Capture) -> bool,
        restore: impl Fn(&Capture) -> Option<bool>,
    ) -> FocusProgress {
        let Some(mut intent) = self
            .intent
            .get_untracked()
            .filter(|intent| intent.target == target)
        else {
            return FocusProgress::Settled;
        };
        if !current(&intent.capture) {
            self.cancel();
            return FocusProgress::Settled;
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
            return self.progress();
        }
        if intent.handoff != before {
            // Publish release before attempting native focus so reentrant
            // blocker changes read the ready intent.
            self.intent.set(Some(intent.clone()));
            if self.blocked.get_untracked() {
                self.cancel();
                return FocusProgress::Settled;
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
        self.progress()
    }

    /// Whether the retained intent still has work for a later frame.
    pub fn progress(&self) -> FocusProgress {
        if self.intent.with_untracked(Option::is_some) {
            FocusProgress::Pending
        } else {
            FocusProgress::Settled
        }
    }

    /// Whether an intent is retained for `target`.
    pub fn pending_for(&self, target: u64) -> bool {
        self.intent.with_untracked(|intent| {
            intent
                .as_ref()
                .is_some_and(|intent| intent.target == target)
        })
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

/// A retained focus intent driven as a UI-thread task.
///
/// The closures are repeatable: the task is polled once per frame until the
/// intent settles, so it cannot consume its inputs on the first poll.
pub struct FocusTask<C, S, V> {
    focus: WindowFocus,
    target: u64,
    visible: V,
    current: C,
    restore: S,
}

impl<C, S, V> FocusTask<C, S, V> {
    pub fn new(focus: WindowFocus, target: u64, visible: V, current: C, restore: S) -> Self {
        Self {
            focus,
            target,
            visible,
            current,
            restore,
        }
    }
}

impl<C, S, V> octarium_ui_window::window::task::Task for FocusTask<C, S, V>
where
    C: Fn(&Capture) -> bool + 'static,
    S: Fn(&Capture) -> Option<bool> + 'static,
    V: Fn() -> bool + 'static,
{
    type Output = FocusProgress;

    fn poll(
        &self,
        cx: &octarium_ui_window::window::task::TaskCx<'_>,
    ) -> octarium_ui_window::window::task::TaskPoll<Self::Output> {
        use octarium_ui_window::window::task::TaskPoll;

        if cx.is_cancelled() {
            self.focus.cancel();
            return TaskPoll::Cancelled;
        }
        match self
            .focus
            .poll(self.target, (self.visible)(), &self.current, &self.restore)
        {
            FocusProgress::Pending => TaskPoll::Pending,
            settled => TaskPoll::Ready(settled),
        }
    }

    fn cancel(&self) {
        self.focus.cancel();
    }
}

#[cfg(test)]
mod task_tests {
    use octarium_api::{BackendId, WorkspaceKey};
    use octarium_domain::workspace::WorkspaceId;
    use octarium_ui_window::dock::tiling::LeafId;
    use octarium_ui_window::window::FramePhase;
    use octarium_ui_window::window::task::{Task, TaskCx, TaskPoll};

    use super::*;

    fn capture() -> Capture {
        Capture {
            workspace: WorkspaceKey {
                backend: BackendId::parse("focus-task").unwrap(),
                workspace: WorkspaceId::parse("one").unwrap(),
            },
            authority: 1,
            service: None,
            leaf: LeafId(0),
            resource: None,
        }
    }

    #[test]
    fn a_focus_task_polls_until_the_intent_settles() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let focus = WindowFocus::default();
        focus.request(7, || Some(capture()));
        assert!(focus.pending_for(7));
        let task = FocusTask::new(
            focus,
            7,
            || true,
            |_: &Capture| true,
            |_: &Capture| Some(true),
        );
        let cancelled = || false;
        let cx = TaskCx {
            phase: FramePhase::Frame,
            cancelled: &cancelled,
        };
        assert!(matches!(
            task.poll(&cx),
            TaskPoll::Ready(FocusProgress::Settled)
        ));
        assert!(!focus.pending_for(7));
    }

    #[test]
    fn a_cancelled_task_releases_the_intent() {
        let runtime = nsh_core::element::reactive::Runtime::default();
        let _entered = runtime.enter();
        let focus = WindowFocus::default();
        focus.request(7, || Some(capture()));
        let task = FocusTask::new(
            focus,
            7,
            || true,
            |_: &Capture| true,
            |_: &Capture| Some(true),
        );
        let cancelled = || true;
        let cx = TaskCx {
            phase: FramePhase::Frame,
            cancelled: &cancelled,
        };
        assert!(matches!(task.poll(&cx), TaskPoll::Cancelled));
        assert!(!focus.pending_for(7));
    }
}
