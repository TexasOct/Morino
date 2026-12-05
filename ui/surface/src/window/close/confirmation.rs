//! Retains the window-level prompt and consumes its original callback once.
use std::{cell::Cell, rc::Rc};

use nsh_core::prelude::*;

use super::{CloseKind, ClosePrompt};

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct WindowCloseRequest {
    pub id: u64,
    pub prompt: ClosePrompt,
    on_confirm: Rc<dyn Fn()>,
    on_cancel: Rc<dyn Fn()>,
}

impl PartialEq for WindowCloseRequest {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.prompt == other.prompt
    }
}

#[derive(Clone)]
pub struct WindowClose {
    pending: Signal<Option<WindowCloseRequest>>,
    sequence: Cell<u64>,
}

impl Default for WindowClose {
    fn default() -> Self {
        Self {
            pending: signal(None),
            sequence: Cell::new(0),
        }
    }
}

impl WindowClose {
    pub fn pending(&self) -> ReadSignal<Option<WindowCloseRequest>> {
        self.pending.read_only()
    }

    pub fn request(
        &self,
        requirement: CloseKind,
        on_confirm: Rc<dyn Fn()>,
        on_cancel: Rc<dyn Fn()>,
    ) {
        match requirement {
            CloseKind::Direct | CloseKind::Decide(_) => {
                self.pending.set(None);
                on_confirm();
            }
            CloseKind::Confirm(prompt) => {
                if self.pending.with_untracked(Option::is_some) {
                    return;
                }
                let id = self.sequence.get().wrapping_add(1);
                self.sequence.set(id);
                self.pending.set(Some(WindowCloseRequest {
                    id,
                    prompt,
                    on_confirm,
                    on_cancel,
                }));
            }
        }
    }

    pub fn confirm(&self) {
        self.resolve(|request| &request.on_confirm);
    }

    pub fn cancel(&self) {
        self.resolve(|request| &request.on_cancel);
    }

    fn resolve(&self, choose: impl FnOnce(&WindowCloseRequest) -> &Rc<dyn Fn()>) {
        if let Some(callback) = self
            .pending
            .with_untracked(|pending| pending.as_ref().map(|request| choose(request).clone()))
        {
            self.pending.set(None);
            callback();
        }
    }
}
