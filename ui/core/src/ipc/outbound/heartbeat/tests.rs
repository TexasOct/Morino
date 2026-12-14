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
