use super::*;

fn demand(jump_epoch: u64, direction_revision: u64) -> DemandFence {
    DemandFence {
        jump_epoch,
        local_jump_epoch: 2,
        request: 5,
        cache_revision: 6,
        reader_revision: Some(9),
        direction_revision,
    }
}

#[test]
fn a_full_local_mailbox_gets_one_retry() {
    use octarium_api::ErrorCode;

    assert!(may_retry_admission(0, ErrorCode::QueueFull));
    assert!(!may_retry_admission(1, ErrorCode::QueueFull));
    for terminal in [
        ErrorCode::Closed,
        ErrorCode::StaleGeneration,
        ErrorCode::Busy,
    ] {
        assert!(!may_retry_admission(0, terminal));
    }
}

#[test]
fn a_local_retry_cannot_cross_a_reader_or_dispatch_change() {
    let original = demand(7, 3);
    let changes = [
        DemandFence {
            local_jump_epoch: 3,
            ..original
        },
        DemandFence {
            request: 6,
            ..original
        },
        DemandFence {
            cache_revision: 7,
            ..original
        },
        DemandFence {
            reader_revision: Some(10),
            ..original
        },
    ];
    for explicit in [false, true] {
        for changed in changes {
            assert!(!demand_accepted(
                original,
                changed,
                true,
                explicit,
                true,
                true,
                Some(HistoryLoad::Idle),
            ));
        }
    }
}

#[test]
fn local_failure_only_blocks_automatic_demand_in_its_own_scope() {
    let scope = FailureScope {
        request: 5,
        cache_revision: 6,
        reader_revision: Some(9),
        jump_epoch: 7,
        local_jump_epoch: 2,
    };
    assert!(locally_failed(Some(scope), scope, false));
    assert!(!locally_failed(Some(scope), scope, true));
    assert!(!locally_failed(None, scope, false));
    for new_scope in [
        FailureScope {
            request: 6,
            ..scope
        },
        FailureScope {
            cache_revision: 7,
            ..scope
        },
        FailureScope {
            reader_revision: Some(10),
            ..scope
        },
        FailureScope {
            jump_epoch: 8,
            ..scope
        },
        FailureScope {
            local_jump_epoch: 3,
            ..scope
        },
    ] {
        assert!(!locally_failed(Some(scope), new_scope, false));
    }
}

#[test]
fn upward_reading_prefetches_before_the_hard_top() {
    assert!(should_prefetch(
        true,
        700.0,
        550.0,
        800.0,
        true,
        Some(HistoryLoad::Idle)
    ));
    assert!(!should_prefetch(
        true,
        900.0,
        700.0,
        800.0,
        true,
        Some(HistoryLoad::Idle)
    ));
    assert!(should_prefetch(true, 80.0, 60.0, 40.0, true, None));
}

#[test]
fn layout_prepend_idle_and_downward_scroll_do_not_fetch() {
    assert!(!should_prefetch(
        false,
        300.0,
        100.0,
        800.0,
        true,
        Some(HistoryLoad::Idle)
    ));
    assert!(!should_prefetch(
        true,
        100.0,
        100.0,
        800.0,
        true,
        Some(HistoryLoad::Idle)
    ));
    assert!(!should_prefetch(
        true,
        50.0,
        100.0,
        800.0,
        true,
        Some(HistoryLoad::Idle)
    ));
    assert!(!should_prefetch(
        true,
        100.0,
        50.0,
        800.0,
        false,
        Some(HistoryLoad::Idle)
    ));
}

#[test]
fn failed_refresh_accepts_explicit_retry_without_background_retry() {
    let failed = Some(HistoryLoad::Failed(octarium_api::ErrorCode::Backpressure));
    assert!(can_request(true, failed, true));
    assert!(!can_request(true, failed, false));
    assert!(!can_request(false, Some(HistoryLoad::Idle), true));
    assert!(!can_request(true, Some(HistoryLoad::Loading), true));
}

#[test]
fn one_measurement_at_a_time_blocks_overlapping_demands() {
    let measuring = std::rc::Rc::new(std::cell::Cell::new(false));
    let first = MeasurementGuard::acquire(measuring.clone()).expect("first measurement");
    assert!(MeasurementGuard::acquire(measuring.clone()).is_none());
    drop(first);
    assert!(MeasurementGuard::acquire(measuring.clone()).is_some());
}

#[test]
fn continuous_upward_input_stays_consumed_until_an_idle_gap_or_reversal() {
    use std::time::{Duration, Instant};

    let start = Instant::now();
    let mut burst = UpwardBurst::default();
    assert!(!burst.available());
    burst.observe(start);
    assert!(burst.available());
    burst.consume_current();
    for tick in [100, 200, 300, 400] {
        burst.observe(start + Duration::from_millis(tick));
        assert!(!burst.available());
    }
    burst.observe(start + Duration::from_millis(650));
    assert!(burst.available());
    burst.consume_current();
    burst.reverse();
    burst.observe(start + Duration::from_millis(651));
    assert!(burst.available());
}

#[test]
fn live_row_churn_and_continued_upward_motion_keep_automatic_demand() {
    // Row publication is not a demand input, and continued upward motion
    // leaves the direction revision alone; only the reader's reversal counts.
    assert!(demand_accepted(
        demand(7, 3),
        demand(7, 3),
        true,
        false,
        true,
        true,
        Some(HistoryLoad::Idle)
    ));
}

#[test]
fn downward_reversal_or_leaving_the_edge_cancels_automatic_demand() {
    assert!(!demand_accepted(
        demand(7, 3),
        demand(7, 4),
        true,
        false,
        true,
        true,
        Some(HistoryLoad::Idle)
    ));
    assert!(!demand_accepted(
        demand(7, 3),
        demand(7, 3),
        true,
        false,
        false,
        true,
        Some(HistoryLoad::Idle)
    ));
}

#[test]
fn source_and_jumplatest_changes_cancel_demand_including_explicit_retry() {
    assert!(!demand_accepted(
        demand(7, 3),
        demand(7, 3),
        false,
        false,
        true,
        true,
        Some(HistoryLoad::Idle)
    ));
    assert!(!demand_accepted(
        demand(7, 3),
        demand(8, 3),
        true,
        false,
        true,
        true,
        Some(HistoryLoad::Idle)
    ));
    assert!(!demand_accepted(
        demand(7, 3),
        demand(8, 3),
        true,
        true,
        false,
        true,
        Some(HistoryLoad::Idle)
    ));
}

#[test]
fn stale_loading_exhaustion_and_failed_automatic_attempts_do_not_send() {
    for load in [HistoryLoad::Loading, HistoryLoad::Loading] {
        assert!(!demand_accepted(
            demand(1, 0),
            demand(1, 0),
            true,
            false,
            true,
            true,
            Some(load)
        ));
    }
    assert!(!demand_accepted(
        demand(1, 0),
        demand(1, 0),
        true,
        false,
        true,
        false,
        Some(HistoryLoad::Idle)
    ));
    assert!(!demand_accepted(
        demand(1, 0),
        demand(1, 0),
        true,
        false,
        true,
        true,
        Some(HistoryLoad::Failed(octarium_api::ErrorCode::Backpressure))
    ));
    assert!(demand_accepted(
        demand(1, 0),
        demand(1, 0),
        true,
        false,
        true,
        true,
        Some(HistoryLoad::Idle)
    ));
}

#[test]
fn explicit_retry_repeats_away_from_the_edge_and_through_failure() {
    let failed = Some(HistoryLoad::Failed(octarium_api::ErrorCode::Backpressure));
    // A reversal, distance from the edge and the failed load are all bypassed,
    // but the same source and JumpLatest epoch still fence the retry.
    assert!(demand_accepted(
        demand(7, 3),
        demand(7, 5),
        true,
        true,
        false,
        true,
        failed
    ));
    assert!(!demand_accepted(
        demand(7, 3),
        demand(7, 5),
        false,
        true,
        false,
        true,
        failed
    ));
}

#[test]
fn pending_reads_coalesce_and_failure_requires_explicit_retry() {
    for load in [
        HistoryLoad::Loading,
        HistoryLoad::Failed(octarium_api::ErrorCode::ReadFailed),
    ] {
        assert!(!should_prefetch(true, 100.0, 50.0, 800.0, true, Some(load)));
    }
    assert!(should_prefetch(
        true,
        100.0,
        50.0,
        800.0,
        true,
        Some(HistoryLoad::Idle)
    ));
    assert!(HistoryLoad::Loading.is_loading());
    assert!(HistoryLoad::Loading.is_loading_earlier());
    assert!(HistoryLoad::LoadingNewer.is_loading());
    assert!(!HistoryLoad::LoadingNewer.is_loading_earlier());
    assert!(!HistoryLoad::Idle.is_loading());
}

#[test]
fn top_edge_covers_parent_list_inset_dead_zone_and_overscroll() {
    assert!(at_top_edge(-20.0));
    assert!(at_top_edge(0.0));
    assert!(at_top_edge(10.0));
    assert!(at_top_edge(space::LG));
    assert!(!at_top_edge(space::LG + 4.0));

    assert_eq!(top_edge_intra(-20.0), -space::LG);
    assert_eq!(top_edge_intra(0.0), -space::LG);
    assert_eq!(top_edge_intra(10.0), 10.0 - space::LG);
}

#[test]
fn negative_overscroll_rebound_is_not_a_downward_reversal() {
    assert!(!is_downward_reversal(-20.0, -5.0));
    assert!(!is_downward_reversal(-5.0, 0.0));
    assert!(!is_downward_reversal(0.0, 0.5));
    assert!(is_downward_reversal(0.0, 10.0));
    assert!(is_downward_reversal(50.0, 60.0));
    assert!(!is_downward_reversal(60.0, 50.0));
}

#[test]
fn downward_prefetch_targets_the_end_of_the_contiguous_window() {
    assert!(near_newer_edge(200.0, 500.0));
    assert!(!near_newer_edge(800.0, 500.0));
}

#[test]
fn resolve_anchor_index_falls_back_through_sources_and_next_row() {
    use octarium_domain::{
        ConversationState,
        session::message::{ContentBlock, MessageRole, NormalizedMessage},
    };
    use octarium_ui_message::{
        groups::ActivityGroups,
        input::{TranscriptRead, TranscriptRevision},
        locale::SessionLocale,
        presentation::Presentation,
        rows,
    };

    let mut conversation = ConversationState::default();
    for index in 0..4 {
        let mut msg = NormalizedMessage::new(
            if index % 2 == 0 {
                MessageRole::User
            } else {
                MessageRole::Assistant
            },
            vec![ContentBlock::Text(format!("msg {index}"))],
            serde_json::json!({"id": format!("m-{index}")}),
        );
        msg.source_entry_id = Some(format!("m-{index}"));
        conversation
            .timeline
            .push(octarium_domain::TimelineItem::Message(msg));
    }
    let mut presentation = Presentation::default();
    presentation.update_read(
        TranscriptRead::new(
            &conversation.timeline,
            conversation.streaming.as_ref(),
            conversation.streaming_hidden,
            &conversation.phase,
            &conversation.activities,
            TranscriptRevision::Canonical(1),
            TranscriptRevision::NoStream,
            None,
            None,
            &[],
            conversation.work_started_at,
        ),
        |_, _| true,
    );
    let mut groups = ActivityGroups::default();
    groups.rebuild(&presentation.rows, |_| false);
    let projected = rows::project(
        rows::next_namespace(),
        &groups,
        &SessionLocale::new(Default::default()),
        None,
    );
    assert!(projected.len() >= 4);

    // Exact RowId match wins first.
    let anchor = edge_anchor_at(&projected, 1, -4.0, 12.0).unwrap();
    assert_eq!(resolve_anchor_index(&projected, anchor), Some(1));

    // If the original RowId disappeared (e.g. merged activity group), match by source key.
    let mut merged = anchor;
    merged.row = projected[0].id; // simulate a stale id by swapping to an unrelated row not in slice
    let tail = &projected[1..];
    assert_eq!(resolve_anchor_index(tail, merged), Some(0));

    // If neither RowId nor source exists, fall back to next_row.
    let mut no_source = merged;
    no_source.source = Some((999_999, 999_999));
    assert_eq!(resolve_anchor_index(tail, no_source), Some(1));
}

#[test]
fn fast_scroll_through_unmeasured_rows_counts_as_user_movement_while_clamps_do_not() {
    use nsh_core::prelude::px;

    let geom = |content_h: f32, viewport_h: f32| ScrollGeometry {
        content: Size::new(px(800.0), px(content_h)),
        viewport: Size::new(px(800.0), px(viewport_h)),
        zoom_scale: 1.0,
    };

    // Fast upward scroll while newly visible rows simultaneously adjust content height.
    assert!(is_user_scroll_move(
        Some(geom(4000.0, 800.0)),
        geom(3970.0, 800.0),
        600.0,
        450.0,
    ));

    // Pure above-viewport height measurement + matching ScrollBy delta is NOT user movement.
    assert!(!is_user_scroll_move(
        Some(geom(4000.0, 800.0)),
        geom(4120.0, 800.0),
        600.0,
        720.0,
    ));
    assert!(!is_user_scroll_move(
        Some(geom(4000.0, 800.0)),
        geom(3880.0, 800.0),
        600.0,
        480.0,
    ));

    // Content shrinking at the bottom edge clamps offset without user movement.
    assert!(!is_user_scroll_move(
        Some(geom(3000.0, 800.0)),
        geom(2600.0, 800.0),
        2000.0,
        1800.0,
    ));

    // Viewport resize is NOT user movement.
    assert!(!is_user_scroll_move(
        Some(geom(4000.0, 800.0)),
        geom(4000.0, 700.0),
        600.0,
        500.0,
    ));

    // Unchanged offset is NOT user movement.
    assert!(!is_user_scroll_move(
        Some(geom(4000.0, 800.0)),
        geom(4200.0, 800.0),
        600.0,
        600.0,
    ));
}

#[test]
fn leaving_the_edge_rearms_a_continuous_upward_scroll_gesture() {
    use std::time::{Duration, Instant};

    let start = Instant::now();
    let mut burst = UpwardBurst::default();
    burst.observe(start);
    burst.consume_current();
    // Staying at the edge keeps continuous ticks consumed.
    burst.observe(start + Duration::from_millis(50));
    assert!(!burst.available());
    // Leaving the edge (e.g. shifted down by a prepended page) re-arms the next approach.
    burst.leave_edge();
    burst.observe(start + Duration::from_millis(100));
    assert!(burst.available());
}
