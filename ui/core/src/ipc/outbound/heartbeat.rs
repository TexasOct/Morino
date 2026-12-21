//! Advisory liveness of this physical lane, never workspace readiness.
//!
//! Missed Pong cannot yet terminate a lane: legacy daemon dispatch/writer
//! fairness is not bounded. One weak monitor and the existing unique reader
//! share this state; neither depends on window visibility or replays requests.
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use octarium_protocol::{ChannelId, FrameKind, Limits, encode_payload};
use octarium_sync::PoisonExt;
use octarium_transport::{FRAME_WRITE_TIMEOUT, Transport, TransportError, send_frame};

const IDLE: Duration = Duration::from_secs(15);
const SUSPECT_RETRY: Duration = Duration::from_secs(2);
pub(super) const ADMISSION: Duration = Duration::from_secs(2);
const RESPONSE: Duration = Duration::from_secs(10);
const SCHEDULER_GAP: Duration = Duration::from_secs(5);
pub(super) const TICK: Duration = Duration::from_millis(100);

/// Receive-side evidence only; no variant grants workspace or mutation rights.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkHealth {
    Unverified,
    Responsive,
    Suspect,
    ControlCongested,
    Closed,
}

/// Bounded diagnostic state for one physical connection, not a session index.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LinkHealthSnapshot {
    pub health: LinkHealth,
    pub consecutive_misses: u32,
    pub last_round_trip: Option<Duration>,
}

struct Probe {
    nonce: [u8; 16],
    admitted: Instant,
    writing: bool,
    sent: Option<Instant>,
}

pub(super) struct Heartbeat {
    last_tick: Instant,
    last_received: Instant,
    retry_at: Instant,
    pending: Option<Probe>,
    snapshot: LinkHealthSnapshot,
}

impl Heartbeat {
    pub(super) fn new(now: Instant) -> Self {
        Self {
            last_tick: now,
            last_received: now,
            retry_at: now + IDLE,
            pending: None,
            snapshot: LinkHealthSnapshot {
                health: LinkHealth::Unverified,
                consecutive_misses: 0,
                last_round_trip: None,
            },
        }
    }

    fn tick(&mut self, now: Instant, nonce: [u8; 16]) -> Option<[u8; 16]> {
        if now.saturating_duration_since(self.last_tick) > SCHEDULER_GAP {
            // Sleep / scheduler suspension is not three missed live probes.
            self.pending = None;
            self.snapshot.health = LinkHealth::Unverified;
            self.snapshot.consecutive_misses = 0;
            self.retry_at = now;
        }
        self.last_tick = now;
        if let Some(probe) = &self.pending {
            let expired = match probe.sent {
                Some(sent) => now.saturating_duration_since(sent) >= RESPONSE,
                None => {
                    !probe.writing && now.saturating_duration_since(probe.admitted) >= ADMISSION
                }
            };
            if expired {
                self.snapshot.health = if probe.sent.is_none() {
                    LinkHealth::ControlCongested
                } else if self.last_received > probe.admitted {
                    LinkHealth::Responsive
                } else {
                    self.snapshot.consecutive_misses =
                        self.snapshot.consecutive_misses.saturating_add(1);
                    LinkHealth::Suspect
                };
                self.pending = None;
                // Confirm suspected dead links quickly without increasing healthy idle traffic.
                self.retry_at = now
                    + if self.snapshot.health == LinkHealth::Suspect {
                        SUSPECT_RETRY
                    } else {
                        IDLE
                    };
            }
        }
        if self.pending.is_none() && now >= self.retry_at {
            self.pending = Some(Probe {
                nonce,
                admitted: now,
                writing: false,
                sent: None,
            });
            return Some(nonce);
        }
        None
    }

    #[cfg(test)]
    pub(in crate::ipc::outbound) fn queue_test_probe(&mut self, now: Instant, nonce: [u8; 16]) {
        *self = Self::new(now);
        self.retry_at = now;
        assert_eq!(self.tick(now, nonce), Some(nonce));
    }

    fn waiting_to_send(&self, nonce: &[u8; 16]) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|probe| &probe.nonce == nonce && !probe.writing && probe.sent.is_none())
    }

    fn unsent(&mut self, now: Instant) -> Option<[u8; 16]> {
        let probe = self.pending.as_ref()?;
        if probe.writing || probe.sent.is_some() {
            return None;
        }
        if now.saturating_duration_since(probe.admitted) >= ADMISSION {
            self.blocked(now);
            return None;
        }
        let probe = self
            .pending
            .as_mut()
            .expect("the pending probe was validated");
        probe.writing = true;
        Some(probe.nonce)
    }

    fn sent(&mut self, nonce: &[u8; 16], now: Instant) {
        if let Some(probe) = &mut self.pending
            && &probe.nonce == nonce
        {
            probe.writing = false;
            probe.sent = Some(now);
        }
    }

    pub(super) fn received(&mut self, now: Instant) {
        self.last_received = now;
        self.retry_at = now + IDLE;
        self.snapshot.health = LinkHealth::Responsive;
        self.snapshot.consecutive_misses = 0;
    }

    pub(super) fn pong(&mut self, bytes: &[u8], now: Instant) {
        if let Some(probe) = &self.pending
            && bytes == probe.nonce
        {
            // Reader may win the race with send() returning to the monitor.
            self.snapshot.last_round_trip =
                probe.sent.map(|sent| now.saturating_duration_since(sent));
            self.pending = None;
            self.received(now);
        }
    }

    fn blocked(&mut self, now: Instant) {
        self.pending = None;
        self.snapshot.health = LinkHealth::ControlCongested;
        self.retry_at = now + IDLE;
    }
}

/// The unique reader can publish liveness without retaining the writer.
#[derive(Clone)]
pub struct HeartbeatEvents(pub(super) Arc<Mutex<Heartbeat>>);

impl HeartbeatEvents {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Mutex::new(Heartbeat::new(Instant::now()))))
    }

    pub fn received(&self, now: Instant) {
        self.0.lock_or_recover().received(now);
    }

    pub fn pong(&self, bytes: &[u8], now: Instant) {
        self.0.lock_or_recover().pong(bytes, now);
    }

    pub(super) fn snapshot(&self) -> LinkHealthSnapshot {
        self.0.lock_or_recover().snapshot
    }

    pub(super) fn tick(&self, now: Instant) -> Option<[u8; 16]> {
        self.0.lock_or_recover().tick_with_random_nonce(now)
    }

    pub(super) fn waiting_to_send(&self, nonce: &[u8; 16]) -> bool {
        self.0.lock_or_recover().waiting_to_send(nonce)
    }

    pub(super) fn expire_admission(&self, nonce: &[u8; 16]) {
        let mut state = self.0.lock_or_recover();
        if state.waiting_to_send(nonce) {
            state.blocked(Instant::now());
        }
    }

    /// The caller owns the physical writer. Release the state lock during I/O
    /// so the unique reader can record a Pong even before send() returns.
    pub(super) fn send_probe(
        &self,
        writer: &mut dyn Transport,
        limits: &Limits,
    ) -> Result<(), TransportError> {
        let Some(nonce) = self.0.lock_or_recover().unsent(Instant::now()) else {
            return Ok(());
        };
        match encode_payload(FrameKind::Ping, ChannelId::CONTROL, &nonce, limits) {
            Ok(frame) => {
                send_frame(writer, &frame, FRAME_WRITE_TIMEOUT)?;
                self.0.lock_or_recover().sent(&nonce, Instant::now());
            }
            Err(_) => self.0.lock_or_recover().blocked(Instant::now()),
        }
        Ok(())
    }
}

impl Heartbeat {
    fn tick_with_random_nonce(&mut self, now: Instant) -> Option<[u8; 16]> {
        let due = (self.pending.is_none() && now >= self.retry_at)
            || now.saturating_duration_since(self.last_tick) > SCHEDULER_GAP;
        let mut nonce = [0; 16];
        if due && getrandom::fill(&mut nonce).is_err() {
            self.last_tick = now;
            self.blocked(now);
            None
        } else {
            self.tick(now, nonce)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn advance(state: &mut Heartbeat, from: Instant, seconds: u64) {
        for offset in 1..=seconds {
            state.tick(from + Duration::from_secs(offset), [1; 16]);
        }
    }

    #[test]
    fn a_probe_claimed_by_the_writer_is_not_expired_as_waiting_for_admission() {
        let now = Instant::now();
        let mut state = Heartbeat::new(now);
        state.queue_test_probe(now, [8; 16]);
        assert_eq!(state.unsent(now + Duration::from_secs(1)), Some([8; 16]));
        assert!(
            !state.waiting_to_send(&[8; 16]),
            "writer admission is claimed before transport IO"
        );
        state.tick(now + ADMISSION, [1; 16]);
        assert!(
            state.pending.is_some(),
            "admission timeout cannot erase an in-flight Ping"
        );
        let completed = now + ADMISSION + Duration::from_millis(500);
        state.sent(&[8; 16], completed);
        state.pong(&[8; 16], completed + Duration::from_millis(20));
        assert_eq!(
            state.snapshot.last_round_trip,
            Some(Duration::from_millis(20))
        );
        assert_eq!(state.snapshot.health, LinkHealth::Responsive);
    }

    #[test]
    fn idle_probe_is_unique_and_response_deadline_begins_after_send() {
        let now = Instant::now();
        let mut state = Heartbeat::new(now);
        advance(&mut state, now, 14);
        let admission = now + IDLE;
        assert_eq!(state.tick(admission, [2; 16]), Some([2; 16]));
        assert!(
            state
                .tick(admission + Duration::from_secs(1), [3; 16])
                .is_none()
        );
        let sent = admission + Duration::from_secs(1);
        state.sent(&[2; 16], sent);
        advance(&mut state, sent, 9);
        assert_eq!(state.snapshot.consecutive_misses, 0);
        state.tick(sent + RESPONSE, [3; 16]);
        assert_eq!(state.snapshot.health, LinkHealth::Suspect);
        assert_eq!(state.snapshot.consecutive_misses, 1);
    }

    #[test]
    fn only_the_current_nonce_proves_pong_and_duplicates_are_ignored() {
        let now = Instant::now();
        let mut state = Heartbeat::new(now);
        advance(&mut state, now, 14);
        state.tick(now + IDLE, [2; 16]);
        state.sent(&[2; 16], now + IDLE);
        state.pong(&[3; 16], now + IDLE + Duration::from_millis(20));
        assert!(state.pending.is_some());
        assert_eq!(state.snapshot.health, LinkHealth::Unverified);
        state.pong(&[2; 16], now + IDLE + Duration::from_millis(25));
        assert_eq!(state.snapshot.health, LinkHealth::Responsive);
        assert_eq!(
            state.snapshot.last_round_trip,
            Some(Duration::from_millis(25))
        );
        let received = state.last_received;
        state.pong(&[2; 16], now + IDLE + Duration::from_millis(50));
        assert_eq!(state.last_received, received);
        let mut replacement = Heartbeat::new(now);
        replacement.pong(&[2; 16], now);
        assert_eq!(replacement.snapshot.health, LinkHealth::Unverified);
    }

    #[test]
    fn business_receive_delays_idle_and_prevents_false_peer_death() {
        let now = Instant::now();
        let mut state = Heartbeat::new(now);
        for offset in 1..=30 {
            let current = now + Duration::from_secs(offset);
            state.received(current);
            assert!(state.tick(current, [1; 16]).is_none());
        }
        advance(&mut state, now + Duration::from_secs(30), 15);
        let sent = now + Duration::from_secs(45);
        state.sent(&[1; 16], sent);
        state.received(sent + Duration::from_secs(1));
        advance(&mut state, sent, 10);
        assert_eq!(state.snapshot.health, LinkHealth::Responsive);
        assert_eq!(state.snapshot.consecutive_misses, 0);
    }

    #[test]
    fn missing_writer_admission_is_not_a_missed_peer_response() {
        let now = Instant::now();
        let mut state = Heartbeat::new(now);
        advance(&mut state, now, 17);
        assert_eq!(state.snapshot.health, LinkHealth::ControlCongested);
        assert_eq!(state.snapshot.consecutive_misses, 0);
    }

    #[test]
    fn suspension_discards_old_deadlines_and_reprobes_without_counting_misses() {
        let now = Instant::now();
        let mut state = Heartbeat::new(now);
        advance(&mut state, now, 15);
        state.sent(&[1; 16], now + IDLE);
        let wake = now + Duration::from_secs(600);
        assert_eq!(state.tick(wake, [2; 16]), Some([2; 16]));
        assert_eq!(state.snapshot.health, LinkHealth::Unverified);
        assert_eq!(state.snapshot.consecutive_misses, 0);
        state.pong(&[1; 16], wake);
        assert!(state.pending.is_some());
    }

    #[test]
    fn suspect_probe_schedules_fast_confirmation_retry() {
        let now = Instant::now();
        let mut state = Heartbeat::new(now);
        advance(&mut state, now, 14);
        assert_eq!(state.tick(now + IDLE, [2; 16]), Some([2; 16]));
        state.sent(&[2; 16], now + IDLE);
        advance(&mut state, now + IDLE, 9);
        let missed = now + IDLE + RESPONSE;
        assert!(state.tick(missed, [3; 16]).is_none());
        assert_eq!(state.snapshot.health, LinkHealth::Suspect);
        assert_eq!(state.snapshot.consecutive_misses, 1);
        assert!(
            state
                .tick(missed + Duration::from_secs(1), [4; 16])
                .is_none()
        );
        assert_eq!(state.tick(missed + SUSPECT_RETRY, [5; 16]), Some([5; 16]));
    }

    #[test]
    fn advisory_misses_never_claim_closed_or_replay_operations() {
        let now = Instant::now();
        let mut state = Heartbeat::new(now);
        for offset in 1..=100 {
            let current = now + Duration::from_secs(offset);
            if let Some(nonce) = state.tick(current, [1; 16]) {
                state.sent(&nonce, current);
            }
        }
        assert!(state.snapshot.consecutive_misses >= 3);
        assert_eq!(state.snapshot.health, LinkHealth::Suspect);
    }
}
