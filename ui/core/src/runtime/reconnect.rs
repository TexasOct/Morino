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
    pub suspended: bool,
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

    pub fn set_suspended(&mut self, suspended: bool) {
        self.suspended = suspended;
        if suspended {
            self.next_at = None;
        }
    }

    pub fn schedule(&mut self, now: Instant) {
        const BASE: Duration = Duration::from_millis(500);
        const MAX: Duration = Duration::from_secs(30);
        const BUDGET: Duration = Duration::from_secs(300);
        const ATTEMPTS: u32 = 8;
        if self.exhausted {
            return;
        }
        if self.suspended {
            self.next_at = None;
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

    /// Schedule indefinite keepalive probing for verified secondary hosts that
    /// were not explicitly disconnected. Backs off exponentially up to 30s and
    /// then keeps probing at that interval without exhausting.
    pub fn schedule_keepalive(&mut self, now: Instant) {
        const BASE: Duration = Duration::from_millis(500);
        const MAX: Duration = Duration::from_secs(30);
        self.exhausted = false;
        if self.suspended {
            self.next_at = None;
            return;
        }
        let _ = self.started.get_or_insert(now);
        let factor = 1_u32 << self.attempts.min(6);
        let delay = BASE.saturating_mul(factor).min(MAX);
        self.attempts = self.attempts.saturating_add(1);
        self.next_at = Some(now + delay);
    }

    /// Schedule an immediate retry attempt without clearing prior backoff history.
    pub fn retry_now(&mut self, now: Instant) {
        self.exhausted = false;
        self.suspended = false;
        self.started = Some(now);
        self.next_at = Some(now);
    }

    /// Reset backoff counters and schedule an immediate reconnect (e.g. after wake or unpark).
    pub fn reset_and_retry_now(&mut self, now: Instant) {
        self.attempts = 0;
        self.exhausted = false;
        self.suspended = false;
        self.started = Some(now);
        self.next_at = Some(now);
    }

    pub fn take_due(&mut self, now: Instant) -> bool {
        if self.suspended {
            return false;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_schedule_exhausts_after_bounded_attempts() {
        let start = Instant::now();
        let mut state = ReconnectState::default();
        for _ in 0..8 {
            state.schedule(start);
            assert!(!state.exhausted);
            assert!(state.next_at.is_some());
        }
        state.schedule(start);
        assert!(state.exhausted);
        assert!(state.next_at.is_none());
    }

    #[test]
    fn keepalive_schedule_caps_at_thirty_seconds_and_never_exhausts() {
        let start = Instant::now();
        let mut state = ReconnectState::default();
        for _ in 0..25 {
            state.schedule_keepalive(start);
            assert!(!state.exhausted);
            let next = state
                .next_at
                .expect("keepalive always schedules next probe");
            let delay = next.saturating_duration_since(start);
            assert!(delay <= Duration::from_secs(30));
        }
        assert_eq!(
            state.next_at.unwrap().saturating_duration_since(start),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn retry_now_clears_exhausted_and_schedules_immediately() {
        let start = Instant::now();
        let mut state = ReconnectState {
            exhausted: true,
            ..ReconnectState::default()
        };
        state.retry_now(start);
        assert!(!state.exhausted);
        assert_eq!(state.next_at, Some(start));
        assert_eq!(state.started, Some(start));
        assert!(state.take_due(start));
        assert!(state.next_at.is_none());
    }

    #[test]
    fn suspended_freezes_backoff_and_reset_and_retry_now_clears_attempts() {
        let start = Instant::now();
        let mut state = ReconnectState::default();
        state.set_suspended(true);
        state.schedule(start);
        state.schedule_keepalive(start);
        assert_eq!(state.attempts, 0);
        assert!(!state.exhausted);
        assert!(state.next_at.is_none());
        assert!(!state.take_due(start + Duration::from_secs(60)));

        state.set_suspended(false);
        for _ in 0..9 {
            state.schedule(start);
        }
        assert!(state.exhausted);
        state.reset_and_retry_now(start);
        assert!(!state.exhausted);
        assert!(!state.suspended);
        assert_eq!(state.attempts, 0);
        assert_eq!(state.next_at, Some(start));
        assert!(state.take_due(start));
    }
}
