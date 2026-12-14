use super::{TailScroll, disclosure_scroll_target, should_pause_follow_on_upward_move};

#[test]
fn upward_reveal_compensation_follows_pending_growth_and_yields_to_user_scroll() {
    // First frame: no pending target yet.
    assert_eq!(disclosure_scroll_target(0.0, f32::NAN, 12.0), 12.0);
    // The layout ran ahead of the Scroll callback; keep accumulating.
    assert_eq!(disclosure_scroll_target(0.0, 12.0, 12.0), 24.0);
    // A user scroll below the pending target restarts from what they see.
    assert_eq!(disclosure_scroll_target(90.0, 12.0, 6.0), 96.0);
    // A large upward move cancels the pending assumption.
    assert_eq!(disclosure_scroll_target(0.0, 90.0, 6.0), 6.0);
    // A frame may lead the live range; the platform clamps and the pending
    // target catches up when the taller layout arrives.
    assert_eq!(disclosure_scroll_target(290.0, 290.0, 20.0), 310.0);
}

#[test]
fn tail_scroll_retries_shrink_clamps_without_user_input_and_yields_to_user_input() {
    // Requested tail scroll hit a negative clamp without user input: stay auto and retry.
    let (state, auto, retry) = TailScroll::Requested.report(48.0, -32.0, false, false);
    assert!(auto);
    assert!(retry);
    assert!(matches!(state, TailScroll::Settling { retries: 1, .. }));

    // Up to 4 retries are permitted inside the 250ms settling window.
    let mut cur = state;
    for expected_retries in 2..=4 {
        let (next, auto, retry) = cur.report(36.0, -12.0, false, false);
        assert!(auto);
        assert!(retry);
        assert!(matches!(
            next,
            TailScroll::Settling { retries, .. } if retries == expected_retries
        ));
        cur = next;
    }
    let (capped, auto, retry) = cur.report(36.0, -4.0, false, false);
    assert!(auto);
    assert!(!retry);
    assert!(matches!(capped, TailScroll::Settling { retries: 4, .. }));

    // Explicit user input immediately aborts tail settling.
    let (aborted, auto, retry) = capped.report(36.0, -10.0, false, true);
    assert!(!auto);
    assert!(!retry);
    assert!(matches!(aborted, TailScroll::Idle));
}

#[test]
fn follow_only_pauses_on_explicit_user_intent_or_unguarded_static_jump() {
    // Upward offset delta caused by row mutation/re-layout without user input stays following.
    assert!(!should_pause_follow_on_upward_move(
        true, false, false, true, false, 0, 180.0
    ));
    // Static geometry while rows just mutated or tail is settling also stays following.
    assert!(!should_pause_follow_on_upward_move(
        true, false, true, true, false, 0, 180.0
    ));
    assert!(!should_pause_follow_on_upward_move(
        true, false, true, false, true, 0, 180.0
    ));
    // Explicit user input (drag/wheel/key/coasting) pauses follow immediately.
    assert!(should_pause_follow_on_upward_move(
        true, true, false, true, true, 0, 180.0
    ));
    // Static jump away from end when idle without mutation pauses follow.
    assert!(should_pause_follow_on_upward_move(
        true, false, true, false, false, 0, 180.0
    ));
    // Guarded programmatic scroll never pauses follow.
    assert!(!should_pause_follow_on_upward_move(
        true, true, true, false, false, 1, 180.0
    ));
}
