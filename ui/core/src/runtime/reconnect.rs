//! Bounded automatic link-recovery state and UI-facing progress snapshot.

use std::time::{Duration, Instant};

/// Connection-recovery progress published to the UI without leaking timer internals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconnectSnapshot {
    pub active: bool,
    pub attempts: u32,
    pub exhausted: bool,
}

/// Bounded automatic link recovery. It restores a link and observation only;
/// it never replays a command whose outcome was not authoritatively settled.
#[derive(Default)]
pub struct ReconnectState {
    pub attempts: u32,
    pub next_at: Option<Instant>,
    pub started: Option<Instant>,
    pub exhausted: bool,
}

impl ReconnectState {
    pub fn snapshot(&self) -> ReconnectSnapshot {
        ReconnectSnapshot {
            active: self.next_at.is_some(),
            attempts: self.attempts,
            exhausted: self.exhausted,
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn schedule(&mut self, now: Instant) {
        const BASE: Duration = Duration::from_millis(500);
        const MAX: Duration = Duration::from_secs(30);
        const BUDGET: Duration = Duration::from_secs(300);
        const ATTEMPTS: u32 = 8;
        if self.exhausted {
            return;
        }
        let started = *self.started.get_or_insert(now);
        if self.attempts >= ATTEMPTS || now.saturating_duration_since(started) >= BUDGET {
            self.exhausted = true;
            self.next_at = None;
            return;
        }
        let factor = 1_u32 << self.attempts.min(6);
        let delay = BASE.saturating_mul(factor).min(MAX);
        self.attempts = self.attempts.saturating_add(1);
        self.next_at = Some(now + delay);
    }

    pub fn take_due(&mut self, now: Instant) -> bool {
        let Some(at) = self.next_at else {
            return false;
        };
        if now < at {
            return false;
        }
        self.next_at = None;
        true
    }
}
