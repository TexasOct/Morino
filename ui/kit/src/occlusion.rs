//! Per-window overlay custody. Popup-content owners retain leases through exit;
//! native above-scene surfaces keep their runtime, input and focus ownership.
use std::{cell::Cell, rc::Rc, time::Duration};

use nsh_base::{MenuElement, MenuEvent};
use nsh_core::prelude::*;

use crate::design::{
    ColorRole,
    shape::CONTROL,
    space::{SM, XS},
};

mod menu_motion;
mod popup;

pub(crate) use menu_motion::animated_select;
pub use menu_motion::context_menu;
pub use menu_motion::popover;
pub use popup::{ExitState, Popup, PopupExit};

#[derive(Clone, Copy)]
pub struct Occlusion(Signal<usize>, Signal<u64>, Signal<usize>);

impl Occlusion {
    pub fn install() -> Self {
        let owner = Self(signal(0), signal(0), signal(0));
        provide_context(owner);
        owner
    }
    pub fn blocked(self) -> bool {
        self.0.try_get().is_some_and(|count| count > 0)
    }

    /// A modal lease covers the window; focus-only leases such as toasts do not.
    pub fn modal(self) -> bool {
        self.2.try_get().is_some_and(|count| count > 0)
    }

    /// Total currently active occlusion leases (full-window modal covers + popups/menus).
    pub fn active_count(self) -> usize {
        self.0.try_get().unwrap_or(0)
    }

    /// Changes whenever an overlay acquires input, even if it has since closed.
    pub fn acquisition(self) -> Option<u64> {
        self.1.try_get()
    }
}

/// Optional backend observer. `None` is a genuinely modal/full-window cover;
/// a rectangle uses root-view, top-left logical coordinates.
pub type CoverageChange = Option<Option<[f32; 4]>>;
#[derive(Clone)]
pub struct CoverageObserver(pub Rc<dyn Fn(usize, CoverageChange)>);

/// Reports window-wide focus custody at the lease transition, independently
/// of popup geometry and before native component props are delivered.
#[derive(Clone)]
pub struct FocusObserver(pub Rc<dyn Fn(bool)>);

#[derive(Clone)]
pub struct Lease(Rc<LeaseState>);
struct LeaseState {
    owner: Option<Occlusion>,
    active: Cell<bool>,
    observer: Option<CoverageObserver>,
    focus_observer: Option<FocusObserver>,
    region: Cell<Option<[f32; 4]>>,
    full_window: bool,
}
impl LeaseState {
    fn set(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        self.publish();
        if let Some(owner) = self.owner {
            // Root-owned signals may already be disposed when a popup's owner
            // cleans up. Never read reactively or panic during late release.
            untracked(|| {
                if let Some(count) = owner.0.try_get() {
                    let next = if active {
                        count + 1
                    } else {
                        count.saturating_sub(1)
                    };
                    if (count > 0) != (next > 0)
                        && let Some(observer) = &self.focus_observer
                    {
                        (observer.0)(next > 0);
                    }
                    batch(|| {
                        if active && let Some(acquisition) = owner.1.try_get() {
                            owner.1.try_set(acquisition.wrapping_add(1));
                        }
                        owner.0.try_set(next);
                        if self.full_window
                            && let Some(count) = owner.2.try_get()
                        {
                            owner.2.try_set(if active {
                                count + 1
                            } else {
                                count.saturating_sub(1)
                            });
                        }
                    });
                }
            });
        }
    }
    fn publish(&self) {
        if let Some(observer) = &self.observer {
            let region = (self.active.get() && (self.full_window || self.region.get().is_some()))
                .then_some(self.region.get());
            (observer.0)(self as *const Self as usize, region);
        }
    }
}
impl Lease {
    pub fn new() -> Self {
        Self::make(use_context::<CoverageObserver>(), true)
    }
    /// Creates a full-window modal lease bound to an explicit `Occlusion` owner.
    pub fn for_owner(owner: Occlusion) -> Self {
        let lease = Self(Rc::new(LeaseState {
            owner: Some(owner),
            active: Cell::new(false),
            observer: None,
            focus_observer: None,
            region: Cell::new(None),
            full_window: true,
        }));
        let cleanup_lease = lease.clone();
        cleanup(move || cleanup_lease.set(false));
        lease
    }
    /// A focus guard with no visual coverage (the actual regions are measured separately).
    pub fn focus_only() -> Self {
        Self::make(None, false)
    }
    /// A visual/input region that must not capture global focus (e.g. a splitter).
    pub fn coverage_only() -> Self {
        Self(Rc::new(LeaseState {
            owner: None,
            active: Cell::new(false),
            observer: use_context::<CoverageObserver>(),
            focus_observer: None,
            region: Cell::new(None),
            full_window: false,
        }))
        .with_cleanup()
    }
    fn with_cleanup(self) -> Self {
        let release = self.clone();
        cleanup(move || release.set(false));
        self
    }
    fn make(observer: Option<CoverageObserver>, full_window: bool) -> Self {
        let lease = Self(Rc::new(LeaseState {
            owner: use_context::<Occlusion>(),
            active: Cell::new(false),
            observer,
            focus_observer: use_context::<FocusObserver>(),
            region: Cell::new(None),
            full_window,
        }));
        let cleanup_lease = lease.clone();
        cleanup(move || cleanup_lease.set(false));
        lease
    }
    pub fn set(&self, active: bool) {
        self.0.set(active);
    }
    pub fn set_region(&self, region: Option<[f32; 4]>) {
        if self.0.region.replace(region) != region {
            self.0.publish();
        }
    }
}

/// Measures only when a backend subscribes. Default hosts retain their existing
/// focus lease policy and do not create a geometry polling task.
pub fn region(active: impl Fn() -> bool + 'static) -> ElementRef {
    let element = element_ref();
    if use_context::<CoverageObserver>().is_none() {
        return element;
    }
    let lease = Lease::coverage_only();
    effect({
        let lease = lease.clone();
        move || lease.set(active())
    });
    spawn(async move {
        loop {
            if lease.0.active.get() {
                let bounds = element.measure().await.map(|m| {
                    [
                        m.page.x.0,
                        m.page.y.0,
                        m.frame.size.width.0,
                        m.frame.size.height.0,
                    ]
                });
                // A pending/failed measurement is not a full-window modal.
                // Keep the last valid region until the owner releases it.
                if bounds.is_some() {
                    lease.set_region(bounds);
                }
            }
            timer(Duration::from_millis(16)).await;
        }
    });
    element
}
impl Default for Lease {
    fn default() -> Self {
        Self::new()
    }
}
// Owner cleanup releases live leases. Do not call observers from Drop: an
// outstanding geometry future can outlive the reactive runtime during shutdown.

/// A stock tooltip whose coverage follows actual show/close events, not its
/// trigger's mounted lifetime. Applies the Modern overlay bubble frame and
/// bottom-first placement so tooltips stay clear of top window chrome.
pub struct TooltipContent(pub AnyElement);
impl nsh_core::element::IntoTooltip for TooltipContent {
    fn apply_tooltip(self, node: &mut nsh_core::element::ElNode) {
        TooltipWithDelay(self.0, 600.0).apply_tooltip(node);
    }
}

/// Shares the root-overlay recipe while allowing a toolbar-specific delay.
pub(crate) struct TooltipWithDelay(pub AnyElement, pub f64);
impl nsh_core::element::IntoTooltip for TooltipWithDelay {
    fn apply_tooltip(self, node: &mut nsh_core::element::ElNode) {
        let styled = view()
            .bg(crate::style::color(ColorRole::Overlay))
            .rounded(px(CONTROL))
            .px(px(SM))
            .py(px(XS))
            .max_w(px(280.0))
            .shadow_md()
            .child(self.0);
        if use_context::<CoverageObserver>().is_none() {
            let tooltip = nsh_base::tooltip()
                .placement(Placement::Bottom)
                .offset(px(6.0))
                .margin(px(8.0))
                .delay(self.1)
                .child(styled);
            nsh_core::element::IntoTooltip::apply_tooltip(tooltip, node);
            return;
        }
        let shown = signal(false);
        let tooltip = nsh_base::tooltip()
            .placement(Placement::Bottom)
            .offset(px(6.0))
            .margin(px(8.0))
            .delay(self.1)
            .element_ref(&region(move || shown.get()))
            .on_open(move || shown.set(true))
            .on_close(move || shown.set(false))
            .child(styled);
        nsh_core::element::IntoTooltip::apply_tooltip(tooltip, node);
    }
}

/// Backend hook for keyboard custody over native editors. `take` moves the
/// keyboard from a native editor to the surface when an overlay opens, so a
/// field inside it receives keys; `give_back` returns it when the overlay
/// closes and nothing else took it. Absent on hosts without native editors.
#[derive(Clone)]
pub struct KeyboardRelease {
    pub take: Rc<dyn Fn()>,
    pub give_back: Rc<dyn Fn()>,
}

/// Resigns a native AppKit editor's `firstResponder` onto the surface when a
/// non-overlay field gains focus, without restoring back to that editor later.
#[derive(Clone)]
pub struct KeyboardYield(pub Rc<dyn Fn()>);

/// Whether a give-back may run now: no other cover is still open.
fn nothing_else_covers(occlusion: Option<Occlusion>) -> bool {
    !occlusion.is_some_and(Occlusion::blocked)
}

/// FIRST child inside Menu's lazy popup content, never beside its trigger.
/// The framework binds this owner before inserting the overlay, retains it
/// through exit/reopen, and disposes it even when lifecycle Open was canceled.
/// Each open hands the keyboard back from a native editor (see [`KeyboardRelease`]).
pub fn menu() -> MenuElement {
    let lease = Lease::make(use_context::<CoverageObserver>(), false);
    let positioned = lease.clone();
    let hand_off = use_context::<KeyboardRelease>();
    let placed_hand_off = hand_off.clone();
    let occlusion = use_context::<Occlusion>();
    menu_motion::menu(move |event: &MenuEvent| {
        if let MenuEvent::Position(_, bounds, _) = event {
            positioned.set_region(Some([
                bounds.origin.x.0,
                bounds.origin.y.0,
                bounds.size.width.0,
                bounds.size.height.0,
            ]));
            // Every placement, not only mount: a reopen during exit reuses the
            // retained content but is placed again.
            if let Some(hand_off) = &placed_hand_off {
                (hand_off.take)();
            }
        }
    })
    .child(when(
        || true,
        move || {
            lease.set(true);
            // Content mount precedes the first placement, where the field
            // inside the popup would otherwise receive keys in the editor.
            if let Some(hand_off) = &hand_off {
                (hand_off.take)();
            }
            // The popup's content ends after its exit, the one point where
            // its own cover is gone and the keyboard can return.
            let release = lease.clone();
            let give_back = hand_off.clone();
            cleanup(move || {
                release.set(false);
                if let Some(hand_off) = &give_back
                    && nothing_else_covers(occlusion)
                {
                    (hand_off.give_back)();
                }
            });
        },
    ))
}

/// Held for the mounted modal owner's complete lifetime. Like a menu, it takes
/// the keyboard from a native editor and gives it back once it is gone.
pub fn modal() {
    let lease = Lease::new();
    lease.set(true);
    let hand_off = use_context::<KeyboardRelease>();
    let occlusion = use_context::<Occlusion>();
    if let Some(hand_off) = &hand_off {
        (hand_off.take)();
    }
    cleanup(move || {
        // Released before the check, so the modal does not count as covering.
        lease.set(false);
        if let Some(hand_off) = hand_off
            && nothing_else_covers(occlusion)
        {
            (hand_off.give_back)();
        }
    });
}

#[cfg(test)]
mod tests;
