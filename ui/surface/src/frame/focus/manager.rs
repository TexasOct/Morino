//! One outstanding keyboard transfer per mounted window. Logical selection
//! stays in FrameState. Only a real focus event confirms keyboard ownership.

use std::{cell::Cell, rc::Rc, time::Duration};

use morino_ui_kit::{occlusion::Occlusion, scope};
use nsh_core::prelude::*;

use crate::plugin::{GuardArbitrator, GuardKind, HostSnapshot};

#[derive(Clone)]
pub(crate) struct FocusWindow {
    sequence: Rc<Cell<u64>>,
    pending: Rc<Cell<Option<(u64, u64)>>>,
    observed: Signal<Option<u64>>,
}

impl FocusWindow {
    #[cfg(test)]
    pub(crate) fn install() {
        scope::provide_in_scope(Self::new());
    }

    fn new() -> Self {
        Self {
            sequence: Rc::default(),
            pending: Rc::default(),
            observed: signal(None),
        }
    }

    fn next(&self) -> u64 {
        let next = self.sequence.get().wrapping_add(1);
        self.sequence.set(next);
        next
    }
}

/// Keyboard endpoint inherited from the enclosing panel boundary.
#[derive(Clone)]
pub struct PanelFocus {
    window: FocusWindow,
    id: u64,
    eligible: Memo<bool>,
    composing: Option<Memo<bool>>,
}

impl PanelFocus {
    pub(super) fn for_panel(snapshot: HostSnapshot, guards: GuardArbitrator) -> Self {
        let cover = use_context::<Occlusion>();
        let changes = guards.snapshot();
        let mut target = Self::new(move || {
            let guards = changes.get();
            snapshot.visible.get()
                && snapshot.focused.get()
                && snapshot.window_foreground.get()
                && !cover.is_some_and(|cover| cover.blocked())
                && !guards.is_active(GuardKind::NavigationBlock)
                && !guards.is_active(GuardKind::ModalConfirm)
        });
        // Composition keeps the current keyboard owner, but suspends transfers.
        target.composing = Some(computed(move || {
            changes.get().is_active(GuardKind::ImeComposition)
        }));
        target
    }

    /// A standalone content host can supply its own activation facts.
    pub fn new(eligible: impl Fn() -> bool + 'static) -> Self {
        let window = scope::from_scope::<FocusWindow>().unwrap_or_else(|| {
            let window = FocusWindow::new();
            scope::provide_in_scope(window.clone());
            window
        });
        Self {
            id: window.next(),
            window,
            eligible: computed(eligible),
            composing: None,
        }
    }

    pub fn current() -> Option<Self> {
        scope::from_scope()
    }

    pub fn has_keyboard(&self) -> bool {
        self.eligible.get() && self.window.observed.get() == Some(self.id)
    }

    pub fn entered(&self) {
        self.window.pending.set(None);
        if self.window.observed.get_untracked() != Some(self.id) {
            self.window.observed.set(Some(self.id));
        }
    }

    pub fn left(&self) {
        if self.window.observed.try_get() == Some(Some(self.id)) {
            self.window.observed.set(None);
        }
    }

    /// Register in the input's mount owner. A false return means its API is
    /// not mounted yet. Once a command is sent it must never be replayed.
    pub fn register(&self, ready: impl Fn() -> bool + 'static, send: impl Fn() -> bool + 'static) {
        let eligible = self.eligible;
        let enabled = computed(move || eligible.get() && ready());
        let composing = self.composing;
        let transfer = computed(move || enabled.get() && !composing.is_some_and(|ime| ime.get()));
        let target = self.clone();
        let send = Rc::new(send);
        effect(move || {
            if !transfer.get() {
                return;
            }
            let window = &target.window;
            let ticket = (target.id, window.next());
            if window.observed.get_untracked() != Some(target.id) {
                window.pending.set(Some(ticket));
                let pending = window.pending.clone();
                let send = send.clone();
                spawn(async move {
                    // Allow placement and user focus events to settle first.
                    for _ in 0..4 {
                        timer(Duration::from_millis(16)).await;
                        if pending.get() != Some(ticket) || !transfer.get_untracked() {
                            return;
                        }
                        if send() {
                            break;
                        }
                    }
                    if pending.get() == Some(ticket) {
                        pending.set(None);
                    }
                });
            }
            let target = target.clone();
            cleanup(move || {
                if target.window.pending.get() == Some(ticket) {
                    target.window.pending.set(None);
                }
            });
        });
        let target = self.clone();
        effect(move || {
            if enabled.get() {
                let target = target.clone();
                cleanup(move || untracked(|| target.left()));
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use morino_ui_kit::occlusion::Lease;
    use nsh_core::{ApproxTextEngine, Core, Size, element::Root, time::Clock};

    use super::*;
    use crate::plugin::test_snapshot;

    thread_local! {
        static REQUESTS: Cell<Vec<usize>> = const { Cell::new(Vec::new()) };
    }

    #[component]
    fn FocusFixture() -> impl IntoElement {
        FocusWindow::install();
        Occlusion::install();
        let outer = Lease::new();
        let inner = Lease::focus_only();
        let guards = GuardArbitrator::new();
        let selected = signal(0);
        let panel = |index| {
            let mut snapshot = test_snapshot();
            snapshot.focused = computed(move || selected.get() == index);
            let target = PanelFocus::for_panel(snapshot, guards.clone());
            target.register(
                || true,
                move || {
                    let mut requests = REQUESTS.take();
                    requests.push(index);
                    REQUESTS.set(requests);
                    // Simulate an input whose API never mounts.
                    index != 2
                },
            );
            target
        };
        let first = panel(0);
        let second = panel(1);
        let _missing = panel(2);
        spawn(async move {
            // Switch before placement, then acknowledge a user click.
            timer(Duration::from_millis(4)).await;
            second.entered();
            selected.set(1);
            timer(Duration::from_millis(40)).await;
            assert!(second.has_keyboard());
            assert!(!first.has_keyboard());
            assert!(REQUESTS.take().is_empty());

            let ime = guards.acquire(GuardKind::ImeComposition);
            timer(Duration::from_millis(24)).await;
            assert!(second.has_keyboard());
            drop(ime);
            timer(Duration::from_millis(24)).await;
            assert!(REQUESTS.take().is_empty());

            let modal = guards.acquire(GuardKind::ModalConfirm);
            timer(Duration::from_millis(24)).await;
            assert!(!second.has_keyboard());
            selected.set(0);
            timer(Duration::from_millis(24)).await;
            assert!(REQUESTS.take().is_empty());
            outer.set(true);
            inner.set(true);
            drop(modal);
            timer(Duration::from_millis(24)).await;
            inner.set(false);
            timer(Duration::from_millis(24)).await;
            assert!(REQUESTS.take().is_empty());
            outer.set(false);
            timer(Duration::from_millis(40)).await;
            assert_eq!(REQUESTS.take(), vec![0]);
            selected.set(2);
        });
        view()
    }

    #[test]
    fn click_cancels_pending_restore_and_guards_preserve_keyboard_custody() {
        let clock = Clock::manual(SystemTime::UNIX_EPOCH);
        let _entered = clock.enter();
        let mut core = Core::new(ApproxTextEngine, Size::new(px(400.), px(300.)));
        core.mount_root(&Root::new::<FocusFixture>(|| ()));
        for _ in 0..100 {
            core.run_component_tasks();
            core.commit();
            clock.advance_to(clock.now() + Duration::from_millis(4));
        }
        assert_eq!(REQUESTS.take(), vec![2; 4]);
    }
}
