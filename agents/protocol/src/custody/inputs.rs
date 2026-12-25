//! Known-unsent input custody. This is not the runtime's output-event queue.
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

use morino_domain::{
    SessionId,
    session::{PromptImage, queue::QueuePauseReason},
};

use crate::{AgentCommandError, AgentWake, QueueDispatchGate, QueueDispatchHold, Receipt};

pub const INPUTS: usize = 16;
const BYTES: usize = 8 * 1024 * 1024;

pub struct Pending<R = u64> {
    pub receipt: Receipt,
    pub text: String,
    pub images: Vec<PromptImage>,
    pub revision: R,
    bytes: usize,
}

impl<R> Pending<R> {
    pub fn new(receipt: Receipt, text: String, images: Vec<PromptImage>, revision: R) -> Self {
        let bytes = images.iter().fold(text.len(), |n, image| {
            n.saturating_add(image.data.len())
                .saturating_add(image.mime_type.len())
                .saturating_add(image.display_name.as_ref().map_or(0, String::len))
        });
        Self {
            receipt,
            text,
            images,
            revision,
            bytes,
        }
    }
}

/// A cleared occurrence retains bounded payload identity and provenance while
/// Backend rebuilds the queue; it must identify the exact original receipt.
struct Cleared<R> {
    receipt: Receipt,
    revision: R,
    text: String,
    images: Vec<PromptImage>,
    bytes: usize,
}

#[derive(Default)]
pub struct Inputs<R = u64> {
    pending: VecDeque<Pending<R>>,
    cleared: Vec<Cleared<R>>,
    cleared_epoch: u64,
    epoch: Arc<AtomicU64>,
    bytes: usize,
    pub gate: QueueDispatchGate,
    holds: Arc<AtomicUsize>,
    wake: Option<AgentWake>,
    pub pause: Option<QueuePauseReason>,
}

impl<R: Copy> Inputs<R> {
    pub fn set_wake(&mut self, wake: Option<AgentWake>) {
        self.gate.set_wake(wake.clone());
        self.wake = wake;
    }

    pub fn hold(&self) -> QueueDispatchHold {
        self.holds.fetch_add(1, Ordering::AcqRel);
        self.epoch.fetch_add(1, Ordering::AcqRel);
        let epoch = self.epoch.clone();
        let holds = self.holds.clone();
        let wake = self.wake.clone();
        QueueDispatchHold::new(move || {
            if holds.fetch_sub(1, Ordering::AcqRel) == 1 {
                epoch.fetch_add(1, Ordering::AcqRel);
            }
            if let Some(wake) = wake {
                wake();
            }
        })
    }

    pub fn announce(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }

    pub fn held(&self) -> bool {
        self.holds.load(Ordering::Acquire) != 0
    }
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
    pub fn head(&self) -> Option<&Pending<R>> {
        self.pending.front()
    }
    pub fn entries(&self) -> impl Iterator<Item = &Pending<R>> {
        self.pending.iter()
    }
    pub fn captions(&self) -> Vec<String> {
        self.pending.iter().map(|p| p.text.clone()).collect()
    }

    pub fn push(
        &mut self,
        pending: Pending<R>,
        original: Option<&Receipt>,
        session: &SessionId,
    ) -> Result<(), AgentCommandError> {
        if self.cleared_epoch != self.epoch.load(Ordering::Acquire) {
            self.cleared.clear();
        }
        let retained = self
            .cleared
            .iter()
            .filter(|p| Some(&p.receipt) != original)
            .fold(self.bytes, |bytes, p| bytes.saturating_add(p.bytes));
        if self.pending.len() >= INPUTS || retained.saturating_add(pending.bytes) > BYTES {
            return Err(AgentCommandError::Backpressure {
                session_id: session.clone(),
                capacity: INPUTS,
            });
        }
        if let Some(original) = original {
            self.cleared.retain(|p| &p.receipt != original);
        }
        self.bytes += pending.bytes;
        self.pending.push_back(pending);
        Ok(())
    }

    /// Only an accepted dispatch may remove the head. Refusal retains all bytes.
    pub fn dispatched(&mut self) -> Pending<R> {
        let pending = self.pending.pop_front().expect("committed queue head");
        self.bytes -= pending.bytes;
        pending
    }

    pub fn clear(&mut self) -> Vec<String> {
        // One active Backend transaction holds dispatch across clear and replay.
        // A second clear replaces provenance only after the prior phase settles.
        self.cleared_epoch = self.epoch.load(Ordering::Acquire);
        self.cleared = self
            .pending
            .iter()
            .map(|p| Cleared {
                receipt: p.receipt.clone(),
                revision: p.revision,
                text: p.text.clone(),
                images: p.images.clone(),
                bytes: p.bytes,
            })
            .collect();
        self.bytes = 0;
        self.pending.drain(..).map(|p| p.text).collect()
    }

    pub fn replay_revision(
        &self,
        receipt: &Receipt,
        text: &str,
        images: &[PromptImage],
    ) -> Option<R> {
        if self.cleared_epoch != self.epoch.load(Ordering::Acquire) {
            return None;
        }
        self.cleared
            .iter()
            .find(|p| &p.receipt == receipt && p.text == text && p.images == images)
            .map(|p| p.revision)
    }

    /// Explicit resume is the only operation allowed to rebind known-unsent
    /// items to a newly confirmed selection. It never retries an active prompt.
    pub fn resume(&mut self, revision: R) {
        self.resume_with(|_| revision);
    }

    pub fn resume_with(&mut self, mut update: impl FnMut(R) -> R) {
        for pending in &mut self.pending {
            pending.revision = update(pending.revision);
        }
        self.pause = None;
    }
}
