//! Launch custody and close settlement for one terminal.
//!
//! A launch is attempted at most once, and a close is attempted at most once
//! with its outcome retained verbatim. Custody is released only after the owned
//! runtime settles; no attempt is replayed.

use std::{
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

use morino_sync::PoisonExt;

use super::{
    CLOSE_GRACE, TerminalReceipt, TerminalReceiptKind, TerminalScope, TerminalState, Worker,
    runtime::{CloseSettlement, ScopedFactory},
};
use crate::{
    frame::TerminalFrame,
    pty::PtyOpener,
    runtime::{TerminalRuntime, TerminalSize},
    settlement::StartSettlement,
};

pub(super) struct ClosePending {
    pub(super) request: u64,
    pub(super) deadline: Instant,
    /// A deadline timeout is reported once; custody stays until the real join.
    pub(super) timeout_published: bool,
}

impl Worker {
    pub(super) fn start(
        &mut self,
        kind: TerminalReceiptKind,
        request: u64,
        scope: TerminalScope,
        opener: PtyOpener,
        attached: Option<u64>,
        initial_size: TerminalSize,
    ) {
        if self.settlement.is_some()
            || self.runtime.is_some()
            || self.closing.is_some()
            || self.closed.load(Ordering::Acquire)
            || self.released
        {
            // A refused entry never overwrites the original launch/attach receipt.
            self.detail = Some("A terminal observation is already held".into());
            self.dirty = true;
            return;
        }
        self.generation_value = self.generation_value.wrapping_add(1).max(1);
        self.pointer.lock_or_recover().begin(self.generation_value);
        self.generation
            .store(self.generation_value, Ordering::Release);
        self.state = TerminalState::Launching;
        self.detail = None;
        self.no_process = false;
        self.resume_selection = None;
        self.exit = None;
        self.title.clear();
        self.frame = None;
        self.pending = Some((kind, request));
        let factory = match attached {
            Some(terminal) => ScopedFactory::attach(opener, scope.clone(), terminal),
            None => {
                self.size = initial_size;
                ScopedFactory::launch(opener, scope.clone()).with_initial_size(initial_size)
            }
        };
        let initial_colors = *self.requested_colors.lock_or_recover();
        if let Some(colors) = initial_colors {
            self.colors = colors;
        }
        let rgb = |[r, g, b]: [u8; 3]| alacritty_terminal::vte::ansi::Rgb { r, g, b };
        let factory = factory
            .with_initial_colors(initial_colors.map(|[fg, bg]| [rgb(fg), rgb(bg)]))
            .with_images(Some(self.images.clone()))
            .with_termini(self.termini.clone());
        self.settlement = Some(StartSettlement::launch(factory, scope.root()));
        self.dirty = true;
    }

    pub(super) fn advance_close(&mut self) {
        let Some(closing) = self.closing.as_ref() else {
            return;
        };
        let (deadline, timeout_published) = (closing.deadline, closing.timeout_published);
        if self.runtime.is_none() {
            // Still launching: the settle path completes this close. Custody is never
            // dropped by a deadline; only the real settlement decides the outcome.
            if Instant::now() >= deadline && !timeout_published {
                if let Some(closing) = self.closing.as_mut() {
                    closing.timeout_published = true;
                    closing.deadline = Instant::now() + CLOSE_GRACE;
                }
                self.detail =
                    Some("Terminal launch is still settling at the close deadline".into());
                self.dirty = true;
            }
            return;
        }
        let Some(closing) = self.closing.take() else {
            return;
        };
        let result = self
            .runtime
            .as_ref()
            .expect("runtime checked above")
            .close_until(Instant::now());
        match result {
            CloseSettlement::Settled(result) => self.finish_close(closing, Some(result)),
            CloseSettlement::JoinPending => {
                self.closing = Some(if Instant::now() >= closing.deadline {
                    self.detail = Some("Terminal observer join is still pending".into());
                    self.dirty = true;
                    ClosePending {
                        deadline: Instant::now() + CLOSE_GRACE,
                        ..closing
                    }
                } else {
                    closing
                });
            }
        }
    }

    /// Retain custody on a deadline miss; only a real join completes the operation.
    pub(super) fn finish_close(
        &mut self,
        closing: ClosePending,
        result: Option<Result<(), String>>,
    ) {
        if let Some(runtime) = &self.runtime {
            self.resume_selection = runtime.resume_selection();
            // Once the observer is removed its final screen is no longer
            // reconstructible. Keep one owned capture even if close settled
            // while hidden; mailbox/native display copies remain demand-gated.
            self.frame = Some(Arc::new(
                runtime.with_term(|term| TerminalFrame::capture(term)),
            ));
            self.sequence = self.sequence.saturating_add(1);
            self.capture_pending = false;
        }
        // Dropping observation custody also drops its semantic projection.
        self.agent = None;
        self.program_status = None;
        match result {
            Some(Ok(())) => {
                self.runtime = None;
                self.pending = None;
                self.state = TerminalState::Closed;
                self.closed.store(true, Ordering::Release);
                self.publish_close_receipt(TerminalReceipt {
                    kind: TerminalReceiptKind::Close,
                    request: closing.request,
                    generation: self.generation_value,
                    result: Ok(()),
                });
            }
            Some(Err(error)) => {
                // A real failure is not proof that the daemon process closed: report
                // CloseFailed and keep the fact that this controller cannot restart.
                self.runtime = None;
                self.pending = None;
                self.state = TerminalState::CloseFailed;
                self.closed.store(true, Ordering::Release);
                self.detail = Some(error.clone());
                self.publish_close_receipt(TerminalReceipt {
                    kind: TerminalReceiptKind::Close,
                    request: closing.request,
                    generation: self.generation_value,
                    result: Err(error),
                });
            }
            None => {
                // The launch itself failed; that original detail is the close result.
                self.runtime = None;
                self.pending = None;
                self.state = TerminalState::Failed;
                self.closed.store(true, Ordering::Release);
                let detail = self
                    .detail
                    .clone()
                    .unwrap_or_else(|| "Terminal launch failed before the close settled".into());
                self.publish_close_receipt(TerminalReceipt {
                    kind: TerminalReceiptKind::Close,
                    request: closing.request,
                    generation: self.generation_value,
                    result: Err(detail),
                });
            }
        }
        self.dirty = true;
    }

    pub(super) fn close(&mut self, request: u64, generation: u64) {
        // One admitted close per observation: a duplicate never replaces its receipt
        // and a completed close is final.
        if self.closing.is_some() || self.closed.load(Ordering::Acquire) {
            return;
        }
        if generation != self.generation_value {
            self.publish_close_receipt(TerminalReceipt {
                kind: TerminalReceiptKind::Close,
                request,
                generation: self.generation_value,
                result: Err("Terminal close belongs to another observation".into()),
            });
            return;
        }
        if self.settlement.is_none() && self.runtime.is_none() {
            if self.no_process {
                self.finish_close(
                    ClosePending {
                        request,
                        deadline: Instant::now(),
                        timeout_published: false,
                    },
                    Some(Ok(())),
                );
                return;
            }
            self.publish_close_receipt(TerminalReceipt {
                kind: TerminalReceiptKind::Close,
                request,
                generation: self.generation_value,
                result: Err("No terminal observation is held".into()),
            });
            return;
        }
        self.state = TerminalState::Closing;
        self.closing = Some(ClosePending {
            request,
            deadline: Instant::now() + CLOSE_GRACE,
            timeout_published: false,
        });
        self.dirty = true;
        self.publish();
        // A settled runtime closes now; a pending launch completes through adopt().
        self.advance_close();
    }
}
