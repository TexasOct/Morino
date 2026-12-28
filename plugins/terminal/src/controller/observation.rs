//! Runtime observation folded into one published view snapshot.
//!
//! The worker adopts an owned runtime, samples its state once per turn, and
//! republishes only when something changed. Nothing here starts, closes or
//! replays an operation.

use std::sync::{Arc, atomic::Ordering};

use morino_sync::PoisonExt;

use super::{TerminalReceipt, TerminalState, TerminalView, Worker};
use crate::{frame::TerminalFrame, runtime::TerminalRuntime};

impl Worker {
    pub(super) fn adopt(&mut self) {
        let Some(settlement) = &self.settlement else {
            return;
        };
        let Some(result) = settlement.settled() else {
            return;
        };
        let Some((kind, request)) = self.pending.take() else {
            return;
        };
        self.no_process = settlement.proves_no_process();
        self.settlement = None;
        // The original launch/attach outcome is published in its own slot even when
        // a close was admitted while the launch was still settling.
        match result {
            Ok(runtime) => {
                self.size = runtime.size();
                self.focus_owned = runtime.focus_owned();
                self.runtime = Some(runtime);
                if self.closing.is_none() {
                    self.state = TerminalState::Running;
                }
                self.publish_terminal_receipt(TerminalReceipt {
                    kind,
                    request,
                    generation: self.generation_value,
                    result: Ok(()),
                });
            }
            Err(detail) => {
                if self.closing.is_none() {
                    self.state = TerminalState::Failed;
                }
                self.detail = Some(detail.clone());
                self.publish_terminal_receipt(TerminalReceipt {
                    kind,
                    request,
                    generation: self.generation_value,
                    result: Err(detail),
                });
                if let Some(closing) = self.closing.take() {
                    let result = self.no_process.then_some(Ok(()));
                    self.finish_close(closing, result);
                }
            }
        }
        self.dirty = true;
    }

    /// Poll the retained runtime and original launch or close settlement.
    pub(super) fn poll(&mut self) {
        let recapture = self.recapture.swap(false, Ordering::AcqRel);
        let Some(runtime) = &self.runtime else {
            self.capture_pending |= recapture;
            if self.capture_pending
                && self.display_active.load(Ordering::Acquire)
                && self.frame.is_some()
            {
                // Re-notify the retained final screen through the existing
                // sequence gate. Equal notices are suppressed by NSH; native
                // show can precede the worker's mailbox publication. Keep the
                // request pending if observed before demand becomes active.
                self.sequence = self.sequence.saturating_add(1);
                self.capture_pending = false;
                self.dirty = true;
            }
            return;
        };
        if let Some(colors) = *self.requested_colors.lock_or_recover() {
            let rgb = |[r, g, b]: [u8; 3]| alacritty_terminal::vte::ansi::Rgb { r, g, b };
            if runtime.defaults() != [rgb(colors[0]), rgb(colors[1])] {
                runtime.set_default_colors(rgb(colors[0]), rgb(colors[1]));
                self.colors = colors;
                self.dirty = true;
            }
        }
        if let Some(error) = runtime.error()
            && self.detail.as_deref() != Some(error.as_str())
        {
            self.detail = Some(error);
            if self.state == TerminalState::Running {
                self.state = TerminalState::Failed;
            }
            self.dirty = true;
        }
        if runtime.exited() {
            if self.exit.is_none() {
                self.exit = runtime.exit_code();
                self.dirty = true;
            }
            if self.state == TerminalState::Running {
                self.state = TerminalState::Exited;
                self.dirty = true;
            }
        }
        let selection = runtime.resume_selection();
        if selection != self.resume_selection {
            self.resume_selection = selection;
            self.dirty = true;
        }
        let program_status = runtime.program_status();
        if self.program_status != program_status {
            self.program_status = program_status;
            self.dirty = true;
        }
        let agent = runtime.agent_snapshot();
        if self.agent != agent {
            if crate::perf::trace()
                && let Some(agent) = agent.as_deref()
            {
                // Fixed facts only: which product, which lifecycle stage.
                eprintln!(
                    "terminal-agent observed kind={:?} lifecycle={:?}",
                    agent.kind, agent.lifecycle
                );
            }
            self.agent = agent;
            self.dirty = true;
        }
        let focus_owned = runtime.focus_owned();
        if focus_owned != self.focus_owned {
            self.focus_owned = focus_owned;
            self.dirty = true;
            if focus_owned {
                self.capture_pending = true;
            }
        }
        let changed = runtime.take_changed();
        let title = runtime.title();
        if self.title != title {
            self.title = title;
            self.dirty = true;
        }
        self.capture_pending |= changed | recapture;
        let display_allowed = self.focus_owned || self.state != TerminalState::Running;
        if !display_allowed || !self.display_active.load(Ordering::Acquire) {
            // Keep the emulator and tab metadata current, but release the display copy.
            if self.frame.take().is_some() {
                self.capture_pending = true;
                self.dirty = true;
            }
        } else if self.capture_pending {
            let captured = runtime.with_term(|term| TerminalFrame::capture(term));
            self.sequence = self.sequence.saturating_add(1);
            self.frame = Some(Arc::new(captured));
            self.capture_pending = false;
            self.dirty = true;
        }
        if changed {
            let defaults = runtime.defaults();
            self.colors = [
                [defaults[0].r, defaults[0].g, defaults[0].b],
                [defaults[1].r, defaults[1].g, defaults[1].b],
            ];
            self.size = runtime.size();
            self.clipboard = runtime.clipboard();
            self.dirty = true;
        }
    }

    fn publish_terminal_receipt(&self, receipt: TerminalReceipt) {
        self.receipts.lock_or_recover().terminal = Some(receipt);
    }

    pub(super) fn publish_close_receipt(&self, receipt: TerminalReceipt) {
        self.receipts.lock_or_recover().close = Some(receipt);
    }

    pub(super) fn publish(&self) {
        let view = TerminalView {
            generation: self.generation_value,
            sequence: self.sequence,
            state: self.state,
            detail: self.detail.clone(),
            no_process: self.no_process,
            title: self.title.clone(),
            clipboard: self.clipboard.clone(),
            agent: self.agent.clone(),
            program_status: self.program_status.clone(),
            resume_selection: self.resume_selection.clone(),
            size: self.size,
            exit: self.exit,
            frame: self.frame.clone(),
            colors: self.colors,
            can_start: self.settlement.is_none()
                && self.runtime.is_none()
                && self.closing.is_none()
                && !self.closed.load(Ordering::Acquire)
                && !self.released
                && {
                    let admission = self.admission.lock_or_recover();
                    !admission.entry_used && !admission.stopped
                },
            focus_owned: self.focus_owned,
        };
        *self.view.lock_or_recover() = Some(Arc::new(view));
    }
}
