//! Leading/trailing coalescer for high-frequency live delta publications.
//!
//! Control, tool-end, message-end, and settlement events bypass this coalescer
//! and call [`LiveStreamCoalescer::mark_published`] directly. Pure streaming
//! deltas publish immediately on the leading edge and coalesce within
//! [`LIVE_COALESCE_WINDOW`] so UI subscribers never churn on token bursts.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use morino_domain::SessionId;

pub(in crate::backend) const LIVE_COALESCE_WINDOW: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug, Default)]
struct SessionCoalesceState {
    last_published: Option<Instant>,
    pending_due: Option<Instant>,
}

#[derive(Debug, Default)]
pub(in crate::backend) struct LiveStreamCoalescer {
    sessions: HashMap<SessionId, SessionCoalesceState>,
}

impl LiveStreamCoalescer {
    pub(in crate::backend) fn new() -> Self {
        Self::default()
    }

    /// Record a pure streaming delta for `id` using the default 50ms window.
    /// Returns `true` if the session should publish immediately (leading edge),
    /// or `false` if it was coalesced into a trailing flush deadline.
    pub(in crate::backend) fn record_delta(&mut self, id: &SessionId, now: Instant) -> bool {
        self.record_delta_with_window(id, now, LIVE_COALESCE_WINDOW)
    }

    /// Record a pure streaming delta for `id` using an explicit coalescing window.
    pub(in crate::backend) fn record_delta_with_window(
        &mut self,
        id: &SessionId,
        now: Instant,
        window: Duration,
    ) -> bool {
        let entry = self.sessions.entry(id.clone()).or_default();
        match entry.last_published {
            None => {
                entry.last_published = Some(now);
                entry.pending_due = None;
                true
            }
            Some(last) if now.saturating_duration_since(last) >= window => {
                entry.last_published = Some(now);
                entry.pending_due = None;
                true
            }
            Some(last) => {
                if entry.pending_due.is_none() {
                    entry.pending_due = Some(last + window);
                }
                false
            }
        }
    }

    /// Mark `id` as immediately published (used for control/settlement pass-through),
    /// clearing any pending trailing delta flush.
    pub(in crate::backend) fn mark_published(&mut self, id: &SessionId, now: Instant) {
        let entry = self.sessions.entry(id.clone()).or_default();
        entry.last_published = Some(now);
        entry.pending_due = None;
    }

    /// Drain all sessions whose trailing coalesced flush deadline has elapsed.
    pub(in crate::backend) fn take_due(&mut self, now: Instant) -> Vec<SessionId> {
        let mut due = Vec::new();
        for (id, state) in &mut self.sessions {
            if state.pending_due.is_some_and(|deadline| now >= deadline) {
                state.pending_due = None;
                state.last_published = Some(now);
                due.push(id.clone());
            }
        }
        due
    }

    /// Earliest pending trailing flush deadline across all active sessions.
    pub(in crate::backend) fn next_flush_deadline(&self) -> Option<Instant> {
        self.sessions
            .values()
            .filter_map(|state| state.pending_due)
            .min()
    }

    pub(in crate::backend) fn remove(&mut self, id: &SessionId) {
        self.sessions.remove(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leading_edge_publishes_burst_coalesces_and_trailing_flushes() {
        let mut coalescer = LiveStreamCoalescer::new();
        let s = SessionId::new("s-1");
        let t0 = Instant::now();

        // Leading edge publishes immediately.
        assert!(coalescer.record_delta(&s, t0));
        assert_eq!(coalescer.next_flush_deadline(), None);

        // Subsequent deltas inside 50ms coalesce into one trailing flush.
        assert!(!coalescer.record_delta(&s, t0 + Duration::from_millis(10)));
        assert!(!coalescer.record_delta(&s, t0 + Duration::from_millis(25)));
        let deadline = coalescer.next_flush_deadline().expect("trailing deadline");
        assert_eq!(deadline, t0 + LIVE_COALESCE_WINDOW);

        // Before deadline: nothing due.
        assert!(
            coalescer
                .take_due(t0 + Duration::from_millis(49))
                .is_empty()
        );

        // At deadline: flushes once.
        assert_eq!(
            coalescer.take_due(t0 + LIVE_COALESCE_WINDOW),
            vec![s.clone()]
        );
        assert_eq!(coalescer.next_flush_deadline(), None);

        // Next delta after window publishes immediately again.
        assert!(coalescer.record_delta(&s, t0 + Duration::from_millis(100)));
    }

    #[test]
    fn mark_published_clears_pending_trailing_flush() {
        let mut coalescer = LiveStreamCoalescer::new();
        let s = SessionId::new("s-2");
        let t0 = Instant::now();

        assert!(coalescer.record_delta(&s, t0));
        assert!(!coalescer.record_delta(&s, t0 + Duration::from_millis(5)));
        assert!(coalescer.next_flush_deadline().is_some());

        coalescer.mark_published(&s, t0 + Duration::from_millis(12));
        assert_eq!(coalescer.next_flush_deadline(), None);
        assert!(
            coalescer
                .take_due(t0 + Duration::from_millis(100))
                .is_empty()
        );

        coalescer.remove(&s);
        assert!(coalescer.record_delta(&s, t0 + Duration::from_millis(15)));
    }

    #[test]
    fn explicit_background_window_coalesces_for_350ms() {
        let mut coalescer = LiveStreamCoalescer::new();
        let s = SessionId::new("s-bg");
        let t0 = Instant::now();
        let bg = Duration::from_millis(350);

        assert!(coalescer.record_delta_with_window(&s, t0, bg));
        assert!(!coalescer.record_delta_with_window(&s, t0 + Duration::from_millis(80), bg));
        assert!(!coalescer.record_delta_with_window(&s, t0 + Duration::from_millis(200), bg));
        assert_eq!(coalescer.next_flush_deadline(), Some(t0 + bg));
        assert!(coalescer.take_due(t0 + Duration::from_millis(349)).is_empty());
        assert_eq!(coalescer.take_due(t0 + bg), vec![s]);
    }
}
