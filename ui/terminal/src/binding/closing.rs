//! Close admission and retirement for a retained terminal binding.
use std::sync::atomic::Ordering;

use octarium_ui_surface::window::close::{CloseDecision, CloseHandle, CloseJob, CloseProgress};

use super::Binding;
use crate::controller::TerminalState;

impl<O: 'static> Binding<O> {
    pub fn close(self, id: u64) -> Result<Option<CloseHandle>, String> {
        let generation = self.controller.generation();
        let state = self.controller.latest().map(|view| view.state);
        if state == Some(TerminalState::Closed) {
            self.retired.store(true, Ordering::Release);
            self.controller.dispose();
            return Ok(None);
        }
        if generation == 0 && state.is_none_or(|state| state == TerminalState::Idle) {
            // No process was ever admitted. Stop future launch before retiring.
            self.retired.store(true, Ordering::Release);
            self.controller.dispose();
            return Ok(None);
        }
        self.controller.close(id, generation)?;
        Ok(Some(CloseHandle::new(TerminalClose {
            binding: Box::new(self),
            request: id,
            generation,
        })))
    }
}

struct TerminalClose<O> {
    binding: Box<Binding<O>>,
    request: u64,
    generation: u64,
}
impl<O: 'static> CloseJob for TerminalClose<O> {
    fn poll(&self) -> CloseProgress {
        match self.binding.controller.receipts().close.filter(|receipt| {
            receipt.request == self.request && receipt.generation == self.generation
        }) {
            None => CloseProgress::Pending,
            Some(receipt) => match receipt.result {
                Ok(()) => {
                    self.binding.retired.store(true, Ordering::Release);
                    CloseProgress::Closed
                }
                Err(error) => CloseProgress::Failed {
                    error,
                    unknown: true,
                },
            },
        }
    }
    fn decide(&self, _: CloseDecision) -> Result<(), String> {
        Err("A terminal close takes no file decision".into())
    }
}
