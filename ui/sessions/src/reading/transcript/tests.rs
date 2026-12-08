use super::disclosure_scroll_target;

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
