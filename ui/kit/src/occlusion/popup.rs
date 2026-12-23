//! A popup's exact mounted lease and committed lifecycle, not a focus owner.
use std::{cell::RefCell, rc::Rc};

use nsh_base::{MenuElement, MenuEvent};
use nsh_core::{
    element::ParentElement,
    prelude::{Bounds, IntoElement, Points, Signal, cleanup, signal, untracked, use_context, when},
};

use super::{CoverageObserver, KeyboardRelease, Lease, Occlusion, nothing_else_covers};

#[derive(Clone)]
pub struct Popup(Rc<PopupState>);
struct PopupState {
    owner: Option<Occlusion>,
    changed: Signal<u64>,
    state: RefCell<State>,
}
#[derive(Default)]
struct State {
    cycle: u64,
    open: bool,
    committed: bool,
    closed: bool,
    canceled: bool,
    disposed: bool,
    lease: Option<Lease>,
}
#[derive(Clone)]
pub struct PopupExit {
    popup: Popup,
    cycle: u64,
    acquisition: u64,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExitState {
    Waiting,
    Released,
    Canceled,
}
impl Popup {
    /// Construct beside the trigger, outside the disposable command inventory.
    pub fn new() -> Self {
        let popup = Self(Rc::new(PopupState {
            owner: use_context(),
            changed: signal(0),
            state: RefCell::new(State::default()),
        }));
        let ending = popup.clone();
        cleanup(move || {
            ending.0.state.borrow_mut().disposed = true;
            ending.changed();
        });
        popup
    }
    fn changed(&self) {
        untracked(|| {
            if let Some(value) = self.0.changed.try_get() {
                self.0.changed.try_set(value.wrapping_add(1));
            }
        });
    }
    pub fn open_change(&self, open: bool) {
        {
            let mut state = self.0.state.borrow_mut();
            if open && !state.open {
                state.cycle = state.cycle.wrapping_add(1);
                state.committed = false;
                state.closed = false;
                state.canceled = false;
            }
            state.open = open;
        }
        self.changed();
    }
    pub fn opened(&self) {
        self.0.state.borrow_mut().committed = true;
        self.changed();
    }
    pub fn closed(&self) {
        self.0.state.borrow_mut().closed = true;
        self.changed();
    }
    pub fn canceled(&self) {
        self.0.state.borrow_mut().canceled = true;
        self.changed();
    }
    /// Capture only a committed, sole popup. Any later overlay acquisition,
    /// even one released before the next poll, invalidates this witness.
    pub fn exit(&self) -> Option<PopupExit> {
        self.0.changed.try_get()?;
        let owner = self.0.owner?;
        let state = self.0.state.borrow();
        (state.open
            && state.committed
            && !state.canceled
            && !state.disposed
            && state
                .lease
                .as_ref()
                .is_some_and(|lease| lease.0.active.get())
            && owner.0.try_get() == Some(1))
        .then(|| PopupExit {
            popup: self.clone(),
            cycle: state.cycle,
            acquisition: owner.1.get_untracked(),
        })
    }
    /// Whether another overlay owns input. A pending popup's own lazy guard
    /// may not be mounted yet when its Open event arrives; that is not a rival.
    pub fn obscured(&self) -> bool {
        if self.0.changed.try_get().is_none() {
            return true;
        }
        let Some(owner) = self.0.owner else {
            return true;
        };
        let own = usize::from(
            self.0
                .state
                .borrow()
                .lease
                .as_ref()
                .is_some_and(|l| l.0.active.get()),
        );
        owner.0.try_get().is_none_or(|count| count > own)
    }
    /// Committed popup bounds in window coordinates, not the trigger bounds.
    pub fn positioned(&self, event: &MenuEvent) {
        if let MenuEvent::Position(_, bounds, _) = event {
            self.set_bounds(bounds);
        }
    }

    /// Records committed popup bounds from hosts that emit a different event type.
    pub fn set_bounds(&self, bounds: &Bounds<Points>) {
        if let Some(lease) = self.0.state.borrow().lease.as_ref() {
            lease.set_region(Some([
                bounds.origin.x.0,
                bounds.origin.y.0,
                bounds.size.width.0,
                bounds.size.height.0,
            ]));
        }
    }

    /// FIRST lazy child, retaining the same lease through animated exit.
    pub fn guard(&self) -> impl IntoElement {
        let popup = self.clone();
        let keyboard = use_context::<KeyboardRelease>();
        when(
            || true,
            move || {
                let lease = Lease::make(use_context::<CoverageObserver>(), false);
                popup.0.state.borrow_mut().lease = Some(lease.clone());
                lease.set(true);
                popup.changed();
                if let Some(keyboard) = &keyboard {
                    (keyboard.take)();
                }
                let ending = popup.clone();
                let keyboard = keyboard.clone();
                cleanup(move || {
                    // Explicit order: release this exact lease before notifying
                    // observers. The framework's Close may run before or after it.
                    lease.set(false);
                    ending.changed();
                    if let Some(keyboard) = &keyboard
                        && nothing_else_covers(ending.0.owner)
                    {
                        (keyboard.give_back)();
                    }
                });
            },
        )
    }
    pub fn menu(&self) -> MenuElement {
        let opened = self.clone();
        let closed = self.clone();
        let canceled = self.clone();
        let positioned = self.clone();
        super::menu_motion::menu(move |event| positioned.positioned(event))
            .on_open(move || opened.opened())
            .on_close(move || closed.closed())
            .on_cancel(move || canceled.canceled())
            .child(self.guard())
    }
}
impl Default for Popup {
    fn default() -> Self {
        Self::new()
    }
}
impl PartialEq for PopupExit {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.popup.0, &other.popup.0)
            && self.cycle == other.cycle
            && self.acquisition == other.acquisition
    }
}
impl PopupExit {
    pub fn state(&self) -> ExitState {
        let popup = &self.popup;
        if popup.0.changed.try_get().is_none() {
            return ExitState::Canceled;
        }
        let Some(owner) = popup.0.owner else {
            return ExitState::Canceled;
        };
        let state = popup.0.state.borrow();
        if state.disposed
            || state.canceled
            || !state.committed
            || state.cycle != self.cycle
            || owner.1.try_get() != Some(self.acquisition)
        {
            return ExitState::Canceled;
        }
        let active = state
            .lease
            .as_ref()
            .is_some_and(|lease| lease.0.active.get());
        match (active, owner.0.try_get(), state.closed) {
            (true, Some(1), _) => ExitState::Waiting,
            (false, Some(0), true) => ExitState::Released,
            (false, Some(0), false) => ExitState::Waiting,
            _ => ExitState::Canceled,
        }
    }
}
