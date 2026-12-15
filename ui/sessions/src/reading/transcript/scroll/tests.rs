use super::*;
use nsh_core::prelude::*;

use octarium_domain::session::message::MessageRole;
use octarium_ui_message::rows::RowId;

fn row_ids() -> (RowId, RowId) {
    let rows = crate::test_transcript::projected_with_roles(
        1,
        [MessageRole::User, MessageRole::Assistant],
    );
    (rows[0].id, rows[1].id)
}

fn anchor(row: RowId, intra: f32) -> EdgeAnchor {
    EdgeAnchor {
        row,
        source: None,
        next_row: None,
        intra,
        scroll_y: 0.0,
    }
}

fn geometry(content: f32, viewport: f32) -> ScrollGeometry {
    ScrollGeometry {
        content: nsh_core::Size::new(px(800.0), px(content)),
        viewport: nsh_core::Size::new(px(800.0), px(viewport)),
        zoom_scale: 1.0,
    }
}

fn offset(y: f32) -> Point<Points> {
    Point::new(Points(0.0), Points(y))
}

fn env_at(now: Instant, following: bool) -> ScrollEnv {
    ScrollEnv {
        now,
        active: true,
        following,
        detached: false,
        has_earlier: true,
        has_newer: true,
        load: Some(HistoryLoad::Idle),
        cache_revision: Some(0),
    }
}

#[test]
fn follow_requests_one_tail_pin_per_extent_growth_until_landing() {
    let now = Instant::now();
    let env = env_at(now, true);
    let mut controller = ScrollController::new(0);
    // First observation at the tail records geometry.
    let outcome = controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));
    assert!(outcome.commands.is_empty());
    assert!(controller.at_latest());

    // Stream growth asks once for a tail pin.
    let command = controller.on_rows_mutated(&env, true);
    assert!(matches!(command, Some(ScrollCommand::ToEnd)));
    // While that request is pending, more mutations/layouts must not stack up
    // competing tail commands: NSH's pin retargets the same end.
    assert!(controller.on_rows_mutated(&env, true).is_none());
    assert!(controller.on_layout(&env).is_none());

    // The platform reports the new tail after the extent grew.
    let outcome = controller.on_scroll(&env, offset(700.0), geometry(1100.0, 400.0));
    assert!(outcome.commands.is_empty());
    assert!(outcome.follow.is_none());
    assert!(!outcome.invalidate_navigation);
    assert!(controller.at_latest());

    // A later growth after landing can request again.
    assert!(matches!(
        controller.on_rows_mutated(&env, true),
        Some(ScrollCommand::ToEnd)
    ));
}

#[test]
fn genuine_upward_move_during_stream_growth_pauses_follow() {
    let now = Instant::now();
    let env = env_at(now, true);
    let mut controller = ScrollController::new(0);
    controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));

    // No explicit wheel event: a scrollbar/accessibility jump while content is
    // growing must still count as reader movement. `delta_y = -30` is not the
    // layout compensation counterpart of `delta_h = +100`.
    let outcome = controller.on_scroll(&env, offset(570.0), geometry(1100.0, 400.0));
    assert_eq!(outcome.follow, Some(false));
    assert!(outcome.invalidate_navigation);
    assert!(outcome.commands.is_empty());
}

#[test]
fn above_viewport_measurement_and_bottom_clamp_do_not_pause_follow() {
    let now = Instant::now();
    let env = env_at(now, true);
    let mut controller = ScrollController::new(0);
    controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));

    // NSH ScrollBy compensation for a row above the viewport: delta_y == delta_h.
    let outcome = controller.on_scroll(&env, offset(640.0), geometry(1040.0, 400.0));
    assert!(outcome.follow.is_none());
    assert!(!outcome.invalidate_navigation);
    assert!(outcome.commands.is_empty());

    // Shrinking content clamps the bottom edge without user intent.
    let outcome = controller.on_scroll(&env, offset(500.0), geometry(900.0, 400.0));
    assert!(outcome.follow.is_none());
    assert!(!outcome.invalidate_navigation);
    assert!(controller.at_latest());
}

#[test]
fn programmatic_tail_reports_are_not_user_movement() {
    let now = Instant::now();
    let env = env_at(now, true);
    let mut controller = ScrollController::new(0);
    controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));
    assert!(matches!(
        controller.on_rows_mutated(&env, true),
        Some(ScrollCommand::ToEnd)
    ));

    // An intermediate report toward the new end belongs to our tail pin, even
    // though the programmatic guard has already been released.
    let outcome = controller.on_scroll(&env, offset(650.0), geometry(1300.0, 400.0));
    assert!(outcome.follow.is_none());
    assert!(!outcome.invalidate_navigation);
    assert!(outcome.commands.is_empty());

    let outcome = controller.on_scroll(&env, offset(900.0), geometry(1300.0, 400.0));
    assert!(outcome.follow.is_none());
    assert!(controller.at_latest());
}

#[test]
fn anchor_correction_is_bounded_and_resets_after_landing() {
    let (row, _) = row_ids();
    let target = anchor(row, 12.0);
    let mut controller = ScrollController::new(0);
    let now = Instant::now();
    controller.hold_anchor(target);

    let first = controller.anchor_correction(now, true, false, true, 3, 12.0, 1, 0.0);
    assert!(matches!(
        first,
        Some(ScrollCommand::ToIndex {
            index: 3,
            intra
        }) if (intra - 12.0).abs() < f32::EPSILON
    ));
    let second = controller.anchor_correction(now, true, false, true, 3, 12.0, 1, 0.0);
    assert!(second.is_some());
    // The third mismatch exceeds the bounded correction attempt count.
    let third = controller.anchor_correction(now, true, false, true, 3, 12.0, 1, 0.0);
    assert!(third.is_none());

    // A later probe that lands resets the budget.
    controller.hold_anchor(target);
    assert!(
        controller
            .anchor_correction(now, true, false, true, 3, 12.0, 1, 0.0)
            .is_some()
    );
    assert!(
        controller
            .anchor_correction(now, true, false, true, 3, 12.0, 3, 12.0)
            .is_none()
    );
    assert!(
        controller
            .anchor_correction(now, true, false, true, 3, 12.0, 1, 0.0)
            .is_some()
    );
}

#[test]
fn disclosure_hold_blocks_tail_and_pauses_follow_when_growth_moves_the_end() {
    let now = Instant::now();
    let env = env_at(now, true);
    let mut controller = ScrollController::new(0);
    controller.on_scroll(&env, offset(600.0), geometry(1000.0, 400.0));
    let generation = controller.begin_disclosure_open(now);
    // Content grows below the viewport during the reveal animation.
    assert!(controller.on_rows_mutated(&env, true).is_none());
    let outcome = controller.on_scroll(&env, offset(600.0), geometry(1100.0, 400.0));
    assert_eq!(outcome.follow, Some(false));
    assert!(outcome.commands.is_empty());
    assert!(controller.disclosure_held(now + Duration::from_millis(100)));

    // The hold expires on its own even if the view's timer is late.
    controller.expire_disclosure_hold(generation, now + DISCLOSURE_HOLD);
    assert!(!controller.disclosure_held(now + DISCLOSURE_HOLD));
}

#[test]
fn latest_request_clears_anchor_and_reasserts_tail() {
    let (row, _) = row_ids();
    let now = Instant::now();
    let env = env_at(now, true);
    let mut controller = ScrollController::new(0);
    controller.hold_anchor(anchor(row, 4.0));
    let command = controller.request_latest(&env);
    assert!(matches!(command, Some(ScrollCommand::ToEnd)));
    assert!(controller.anchor().is_none());
}

#[test]
fn page_anchor_policy_preserves_top_pin_and_deep_row_without_false_intra_moves() {
    let mut controller = ScrollController::new(0);
    // Top-of-list older page prepend expects the exact top-edge intra offset.
    let top = controller.page_anchor_command(
        PageDirection::Earlier,
        false,
        true,
        2,
        8.0,
        false,
        Some((0, 0.0)),
        true,
    );
    assert!(matches!(top, Some(ScrollCommand::ToIndex { index: 2, .. })));
    // Deep scroll only corrects a row mismatch; approximate intra is not enough.
    let deep_ok = controller.page_anchor_command(
        PageDirection::Earlier,
        false,
        false,
        4,
        0.0,
        false,
        Some((4, 37.0)),
        true,
    );
    assert!(deep_ok.is_none());
    let deep_miss = controller.page_anchor_command(
        PageDirection::Earlier,
        false,
        false,
        4,
        0.0,
        false,
        Some((1, 10.0)),
        true,
    );
    assert!(matches!(
        deep_miss,
        Some(ScrollCommand::ToIndex { index: 4, .. })
    ));
    // Following readers always follow the tail policy, never a paused anchor.
    let following = controller.page_anchor_command(
        PageDirection::Earlier,
        true,
        true,
        2,
        8.0,
        false,
        Some((0, 0.0)),
        true,
    );
    assert!(following.is_none());
    // A newer page only corrects when the anchored row was replaced.
    assert!(
        controller
            .page_anchor_command(
                PageDirection::Newer,
                false,
                false,
                4,
                0.0,
                true,
                Some((0, 0.0)),
                true,
            )
            .is_some()
    );
    assert!(
        controller
            .page_anchor_command(
                PageDirection::Newer,
                false,
                false,
                4,
                0.0,
                false,
                Some((0, 0.0)),
                true,
            )
            .is_none()
    );
}

#[test]
fn unrequested_revision_repin_is_not_user_movement() {
    let now = Instant::now();
    let env = env_at(now, false);
    let mut controller = ScrollController::new(0);
    controller.on_scroll(&env, offset(0.0), geometry(1000.0, 400.0));

    // The row splice moved the offset and bumped the revision in one report.
    // That is NSH's anchoring, not the reader leaving the tail.
    let mut spliced = env;
    spliced.cache_revision = Some(5);
    let outcome = controller.on_scroll(&spliced, offset(100.0), geometry(1000.0, 400.0));
    assert!(!outcome.invalidate_navigation);
    assert!(outcome.follow.is_none());
    assert!(controller.spliced_underneath());

    // Moving toward newer rows (offset increasing) clears the latch.
    let outcome = controller.on_scroll(&spliced, offset(200.0), geometry(1000.0, 400.0));
    assert!(outcome.invalidate_navigation);
    assert!(!controller.spliced_underneath());
}

#[test]
fn explicit_latest_overrides_an_in_flight_programmatic_restore() {
    let now = Instant::now();
    let env = env_at(now, true);
    let mut controller = ScrollController::new(0);
    let _guard = controller.enter_programmatic();
    assert!(matches!(
        controller.request_latest(&env),
        Some(ScrollCommand::ToEnd)
    ));
}
