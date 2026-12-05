//! A retained rename form and the receipt from its original submission.
use std::rc::Rc;

use nsh_core::prelude::*;

use super::RenamePhase as Phase;

pub trait Receipt: Clone + 'static {
    fn phase(&self) -> Phase;
    fn check(&self) -> Result<(), String>;
}

pub struct Fields<T: 'static> {
    value: Signal<String>,
    composing: Signal<bool>,
    visible: Signal<bool>,
    phase: Signal<Option<Phase>>,
    ticket: Signal<Option<T>>,
}

impl<T: 'static> Copy for Fields<T> {}

impl<T: 'static> Clone for Fields<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: Clone + 'static> Default for Fields<T> {
    fn default() -> Self {
        Self {
            value: signal(String::new()),
            composing: signal(false),
            visible: signal(false),
            phase: signal(None),
            ticket: signal_with(None, SignalEquals::Never),
        }
    }
}

impl<T: Clone + 'static> Fields<T> {
    pub fn open<C>(self, capture: C, value: String, trigger: ElementRef) -> Form<C, T> {
        self.value.set(value);
        self.composing.set(false);
        self.visible.set(true);
        self.phase.set(None);
        self.ticket.set(None);
        Form {
            capture,
            value: self.value,
            composing: self.composing,
            visible: self.visible,
            phase: self.phase,
            ticket: self.ticket,
            trigger,
            token: Rc::new(()),
        }
    }
}

#[derive(Clone)]
pub struct Form<C, T: 'static> {
    pub token: Rc<()>,
    pub capture: C,
    pub value: Signal<String>,
    pub composing: Signal<bool>,
    pub visible: Signal<bool>,
    pub phase: Signal<Option<Phase>>,
    ticket: Signal<Option<T>>,
    trigger: ElementRef,
}

impl<C: Clone + 'static, T: Receipt> Form<C, T> {
    pub fn is_current(&self, token: &Rc<()>) -> bool {
        self.visible.get_untracked() && Rc::ptr_eq(&self.token, token)
    }

    pub fn confirm(
        &self,
        blocked: impl FnOnce() -> bool,
        submit: impl FnOnce(&C, String) -> Option<Result<T, String>>,
    ) {
        if !self.visible.get_untracked()
            || self.composing.get_untracked()
            || blocked()
            || matches!(
                self.phase.get_untracked(),
                Some(Phase::Pending | Phase::Unknown(_) | Phase::Completed)
            )
        {
            return;
        }
        let value = self.value.get_untracked().trim().to_owned();
        match submit(&self.capture, value) {
            Some(Ok(ticket)) => {
                self.ticket.set(Some(ticket));
                self.phase.set(Some(Phase::Pending));
            }
            Some(Err(error)) => self.phase.set(Some(Phase::Failed(error))),
            None => {}
        }
    }

    pub fn dismiss(&self, slot: Signal<Option<Self>>, restore_focus: impl FnOnce() -> bool) {
        if self.composing.get_untracked() {
            return;
        }
        if matches!(
            self.phase.get_untracked(),
            Some(Phase::Pending | Phase::Unknown(_))
        ) {
            self.visible.set(false);
        } else {
            slot.set(None);
        }
        if restore_focus() {
            self.trigger.focus();
        }
    }

    pub fn resume(mut self, slot: Signal<Option<Self>>, allowed: bool) {
        if allowed && !self.visible.get_untracked() {
            self.token = Rc::new(());
            let visible = self.visible;
            batch(|| {
                slot.set(Some(self));
                visible.set(true);
            });
        }
    }

    pub fn check(&self) {
        if let Some(ticket) = self.ticket.get_untracked()
            && let Err(error) = ticket.check()
        {
            self.phase.set(Some(Phase::Unknown(error)));
        }
    }

    pub fn poll(&self, slot: Signal<Option<Self>>, restore_focus: impl FnOnce() -> bool) {
        let Some(ticket) = self.ticket.get_untracked() else {
            return;
        };
        let phase = ticket.phase();
        if self.phase.get_untracked().as_ref() != Some(&phase) {
            self.phase.set(Some(phase.clone()));
        }
        if matches!(phase, Phase::Failed(_)) {
            self.ticket.set(None);
        }
        if matches!(phase, Phase::Completed) {
            slot.set(None);
            if self.visible.get_untracked() && restore_focus() {
                self.trigger.focus();
            }
        }
    }
}
