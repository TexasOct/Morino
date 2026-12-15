use octarium_domain::{
    ActivityState, ConversationPhase, ConversationState, HistoryApplyMode, TimelineItem,
    session::plan::PlanStepStatus,
};

use super::*;

#[test]
fn structured_plan_reports_steps_without_chat_or_inferred_completion() {
    let mut projection = projection();
    let params = json!({"threadId":"thread","turnId":"turn","explanation":"Check first",
        "plan":[{"step":"Inspect","status":"completed"},{"step":"Fix","status":"in_progress"},{"step":"Verify","status":"pending"}]});
    assert!(matches!(
        projection
            .notification("turn/plan/updated", &params)
            .unwrap()
            .as_slice(),
        [SessionEvent::Unknown { .. }]
    ));
    assert!(projection.turn.is_none(), "plan cannot start a turn");
    let mut state = ConversationState::default();
    for event in projection
        .accepted_turn(&json!({"turn":{"id":"turn"}}))
        .unwrap()
    {
        state.apply(event);
    }
    for event in projection
        .notification("turn/plan/updated", &params)
        .unwrap()
    {
        state.apply(event);
    }
    let plan = state.plan.as_ref().unwrap();
    assert_eq!(
        plan.steps
            .iter()
            .map(|step| step.status)
            .collect::<Vec<_>>(),
        vec![
            PlanStepStatus::Completed,
            PlanStepStatus::Running,
            PlanStepStatus::Pending
        ]
    );
    assert!(state.timeline.is_empty(), "plan is not assistant prose");
    for event in projection
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn","status":"completed"}}),
        )
        .unwrap()
    {
        state.apply(event);
    }
    assert_eq!(
        state.plan.as_ref().unwrap().steps[1].status,
        PlanStepStatus::Running,
        "settlement cannot invent step outcomes"
    );
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert!(matches!(
        projection
            .notification("turn/plan/updated", &params)
            .unwrap()
            .as_slice(),
        [SessionEvent::Unknown { .. }]
    ));
    for event in projection
        .accepted_turn(&json!({"turn":{"id":"next"}}))
        .unwrap()
    {
        state.apply(event);
    }
    assert!(state.plan.is_none());
    let mut malformed = params.clone();
    malformed["turnId"] = json!("next");
    malformed["plan"][0]["status"] = json!("future");
    assert!(matches!(
        projection
            .notification("turn/plan/updated", &malformed)
            .unwrap()
            .as_slice(),
        [SessionEvent::Unknown { .. }]
    ));
}

#[test]
fn native_compaction_has_one_source_row_without_a_fabricated_summary() {
    let mut projection = projection();
    let mut state = ConversationState::default();
    let params = json!({"threadId":"thread","turnId":"turn","item":{"id":"compact","type":"contextCompaction"}});
    for event in projection.notification("item/started", &params).unwrap() {
        state.apply(event);
    }
    assert!(state.timeline.iter().any(|row| matches!(row, TimelineItem::Compaction(item) if item.state==ActivityState::Running && item.summary.is_none())));
    assert_eq!(state.phase, ConversationPhase::Compacting);
    assert_eq!(projection.selection.is_compacting, Some(true));
    // The deprecated uncorrelated signal is not the operation completion receipt.
    assert!(
        projection
            .notification(
                "thread/compacted",
                &json!({"threadId":"thread","turnId":"turn"})
            )
            .unwrap()
            .is_empty()
    );
    assert!(state.timeline.iter().any(
        |row| matches!(row, TimelineItem::Compaction(item) if item.state==ActivityState::Running)
    ));
    for event in projection.notification("item/completed", &params).unwrap() {
        state.apply(event);
    }
    let rows: Vec<_> = state
        .timeline
        .iter()
        .filter_map(|row| match row {
            TimelineItem::Compaction(item) => Some(item),
            _ => None,
        })
        .collect();
    assert_eq!(rows.len(), 1);
    assert_eq!(state.phase, ConversationPhase::Streaming);
    assert_eq!(projection.selection.is_compacting, Some(false));
    assert_eq!(projection.selection.is_streaming, Some(true));
    let local_id = rows[0].id;
    assert_eq!(rows[0].state, ActivityState::Succeeded);
    assert!(rows[0].summary.is_none());
    let batch = projection.history(None).unwrap();
    assert!(matches!(
        batch.entries[0].kind,
        SessionEntryKind::CompactionMarker
    ));
    for _ in 0..2 {
        state.apply_history_batch(batch.clone(), HistoryApplyMode::Full);
    }
    let rows: Vec<_> = state
        .timeline
        .iter()
        .filter_map(|row| match row {
            TimelineItem::Compaction(item) => Some(item),
            _ => None,
        })
        .collect();
    assert_eq!(
        rows.len(),
        1,
        "live/append/full replay must reconcile by source tuple"
    );
    assert_eq!(rows[0].id, local_id);
    assert!(rows[0].summary.is_none());
    assert!(!state.timeline.iter().any(|row| matches!(
        row,
        TimelineItem::Unknown(_) | TimelineItem::HistoryMessage(_)
    )));
}

#[test]
fn interrupted_compaction_is_not_committed_as_successful_history() {
    let mut projection = projection();
    let mut state = ConversationState::default();
    for event in projection.notification("item/started", &json!({"threadId":"thread","turnId":"turn","item":{"id":"compact","type":"contextCompaction"}})).unwrap() { state.apply(event); }
    for event in projection
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn","status":"interrupted"}}),
        )
        .unwrap()
    {
        state.apply(event);
    }
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert_eq!(projection.selection.is_compacting, Some(false));
    assert!(state.timeline.iter().any(|row| matches!(row, TimelineItem::Diagnostic {message, ..} if message.contains("interrupted"))));
    assert!(state.timeline.iter().any(
        |row| matches!(row,TimelineItem::Compaction(item) if item.state==ActivityState::Interrupted)
    ));
    assert!(projection.history(None).unwrap().entries.is_empty());
    assert!(
        state
            .activities
            .values()
            .all(|activity| activity.state != ActivityState::Running)
    );
}

#[test]
fn completed_turn_settles_uncompleted_compaction_without_fabricating_history() {
    let mut projection = projection();
    let mut state = ConversationState::default();
    for event in projection
        .notification(
            "item/started",
            &json!({"threadId":"thread","turnId":"turn","item":{"id":"compact","type":"contextCompaction"}}),
        )
        .unwrap()
    {
        state.apply(event);
    }
    for event in projection
        .notification(
            "turn/completed",
            &json!({"threadId":"thread","turn":{"id":"turn","status":"completed"}}),
        )
        .unwrap()
    {
        state.apply(event);
    }
    assert_eq!(state.phase, ConversationPhase::Settled);
    assert_eq!(projection.selection.is_compacting, Some(false));
    assert!(state.timeline.iter().any(|row| {
        matches!(row, TimelineItem::Compaction(item) if item.state == ActivityState::Succeeded)
    }));
    assert!(projection.history(None).unwrap().entries.is_empty());
    assert!(
        state
            .activities
            .values()
            .all(|activity| activity.state != ActivityState::Running)
    );
}
