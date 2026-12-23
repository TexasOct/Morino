use octarium_domain::{
    self as domain,
    session::{activity::ActivityTiming, event::SessionEvent},
};

use super::*;

fn start(id: &str) -> PiEvent {
    PiEvent::ToolStart {
        tool_call_id: id.into(),
        tool_name: "bash".into(),
        args: json!({}),
    }
}

fn end(id: &str, failed: bool) -> PiEvent {
    PiEvent::ToolEnd {
        tool_call_id: id.into(),
        tool_name: "bash".into(),
        result: json!({}),
        is_error: failed,
        execution_duration: None,
    }
}

#[test]
fn tool_source_duration_is_not_the_local_reception_interval_or_detached_run_time() {
    let mut session = resource("source-timed");
    session.attach_runtime(1).unwrap();
    let now = Instant::now();
    session.apply_session_event_at((start("a")).into(), now);
    let mut finished = end("a", false);
    if let PiEvent::ToolEnd {
        execution_duration, ..
    } = &mut finished
    {
        *execution_duration = Some(Duration::from_millis(57321));
    }
    session.apply_session_event_at((finished).into(), now + Duration::from_millis(3));
    assert_eq!(
        session.conversation().tool_timings["a"].timing,
        ActivityTiming::Completed {
            elapsed: Duration::from_millis(3)
        }
    );
    assert_eq!(
        session.conversation().activities["a"].execution_duration,
        Some(Duration::from_millis(57321))
    );
    let snapshot = domain::ConversationSnapshot::from(session.conversation());
    assert_eq!(
        snapshot.activities["a"].execution_duration,
        Some(Duration::from_millis(57321))
    );
    assert_eq!(
        snapshot.tool_timings["a"].timing,
        ActivityTiming::Completed {
            elapsed: Duration::from_millis(3)
        }
    );
}

#[test]
fn tool_timing_running_duplicate_start_end_and_failed_result_are_monotonic() {
    for failed in [false, true] {
        let mut session = resource("timed");
        session.attach_runtime(1).unwrap();
        let now = Instant::now();
        session.apply_session_event_at((start("a")).into(), now);
        session.apply_session_event_at((start("a")).into(), now + Duration::from_secs(2));
        assert_eq!(
            session.conversation().tool_timings["a"].timing,
            ActivityTiming::Running { started_at: now }
        );
        // The retained observation is cloned, not mutated by a ticking clock.
        let snapshot =
            domain::session::projection::ConversationSnapshot::from(session.conversation());
        assert_eq!(snapshot.tool_timings, session.conversation().tool_timings);
        session.apply_session_event_at((end("a", failed)).into(), now + Duration::from_secs(5));
        session.apply_session_event_at((end("a", failed)).into(), now + Duration::from_secs(9));
        assert_eq!(
            session.conversation().tool_timings["a"].timing,
            ActivityTiming::Completed {
                elapsed: Duration::from_secs(5)
            }
        );
        assert_eq!(
            session.conversation().activities["a"].state,
            if failed {
                domain::ActivityState::Failed
            } else {
                domain::ActivityState::Succeeded
            }
        );
        session.apply_session_event_at((start("a")).into(), now + Duration::from_secs(10));
        assert!(!session.conversation().tool_timings.contains_key("a"));
    }
}

#[test]
fn tool_timing_unmatched_end_reuse_and_foreign_generation_do_not_invent_duration() {
    let mut session = resource("timed");
    session.attach_runtime(1).unwrap();
    let now = Instant::now();
    session.apply_session_event_at((end("unmatched", false)).into(), now);
    session.apply_session_event_at((start("unmatched")).into(), now);
    assert!(session.conversation().tool_timings.is_empty());
    session.apply_session_event_at((start("a")).into(), now);
    session.apply_session_event_at((end("a", false)).into(), now + Duration::from_secs(2));
    session.note_exit(Some(0));
    session.attach_runtime(2).unwrap();
    assert!(matches!(
        session.route_runtime_event((pi_event("timed", 1, start("late"))).into()),
        RoutedEvent::Rejected(EventRejection::StaleGeneration)
    ));
    assert!(matches!(
        session.route_runtime_event((pi_event("foreign", 2, start("foreign"))).into()),
        RoutedEvent::Rejected(EventRejection::ForeignSession)
    ));
    assert_eq!(session.conversation().tool_timings.len(), 1);
    session.apply_session_event_at((start("a")).into(), now + Duration::from_secs(10));
    assert!(session.conversation().tool_timings.is_empty());
}

#[test]
fn background_tool_timing_survives_parent_settlement_and_another_turn_abort() {
    let mut session = resource("timed");
    session.attach_runtime(1).unwrap();
    let now = Instant::now();
    session.apply_session_event_at(start("a").into(), now);
    session.apply_session_event_at(PiEvent::AgentSettled.into(), now + Duration::from_secs(2));
    assert_eq!(
        session.conversation().tool_timings["a"].timing,
        ActivityTiming::Running { started_at: now }
    );
    session.apply_session_event_at(PiEvent::AgentStart.into(), now + Duration::from_secs(3));
    let mut aborted = NormalizedMessage::new(MessageRole::Assistant, vec![], json!({}));
    aborted.stop_reason = Some("aborted".into());
    session.apply_session_event_at(
        PiEvent::MessageEnd { message: aborted }.into(),
        now + Duration::from_secs(4),
    );
    session.apply_session_event_at(PiEvent::AgentSettled.into(), now + Duration::from_secs(5));
    session.apply_session_event_at(end("a", false).into(), now + Duration::from_secs(8));
    assert_eq!(
        session.conversation().tool_timings["a"].timing,
        ActivityTiming::Completed {
            elapsed: Duration::from_secs(8)
        }
    );
    assert_eq!(
        session.conversation().phase,
        domain::ConversationPhase::Settled
    );
}

#[test]
fn settled_parent_exit_interrupts_only_unfinished_tools_and_omits_their_clocks() {
    let mut session = resource("timed");
    session.attach_runtime(1).unwrap();
    let now = Instant::now();
    session.apply_session_event_at(start("done").into(), now);
    session.apply_session_event_at(end("done", false).into(), now + Duration::from_secs(1));
    session.apply_session_event_at(start("background").into(), now);
    session.apply_session_event_at(PiEvent::AgentSettled.into(), now + Duration::from_secs(2));
    session.note_exit(Some(0));
    session.note_exit(Some(0));
    assert_eq!(
        session.conversation().phase,
        domain::ConversationPhase::Settled
    );
    assert_eq!(session.summary().runtime_state, RuntimeState::Dormant);
    assert_eq!(
        session.conversation().activities["background"].state,
        domain::ActivityState::Interrupted
    );
    assert_eq!(
        session.conversation().activities["done"].state,
        domain::ActivityState::Succeeded
    );
    assert!(
        !session
            .conversation()
            .tool_timings
            .contains_key("background")
    );
    assert_eq!(
        session.conversation().tool_timings["done"].timing,
        ActivityTiming::Completed {
            elapsed: Duration::from_secs(1)
        }
    );
}

#[test]
fn tool_timing_omits_unfinished_on_exact_interruption_exit_and_matching_stop_only() {
    let mut session = resource("timed");
    session.attach_runtime(1).unwrap();
    let now = Instant::now();
    session.apply_session_event_at(start("a").into(), now);
    session.apply_session_event_at(
        SessionEvent::ToolStateUpdated {
            tool_call_id: "a".into(),
            tool_name: "bash".into(),
            state: domain::ActivityState::Interrupted,
        },
        now + Duration::from_secs(2),
    );
    assert!(session.conversation().tool_timings.is_empty());
    session.apply_session_event_at(end("a", false).into(), now + Duration::from_secs(3));
    assert!(session.conversation().tool_timings.is_empty());
    let mut session = resource("timed");
    session.attach_runtime(1).unwrap();
    session.apply_session_event_at((start("a")).into(), Instant::now());
    session.note_exit(Some(1));
    session.note_exit(Some(1));
    assert!(session.conversation().tool_timings.is_empty());
    session.attach_runtime(2).unwrap();
    session.apply_session_event_at((start("b")).into(), Instant::now());
    assert_eq!(
        session.request_close(Instant::now()),
        CloseRequest::AwaitDecision
    );
    session.confirm_stop_and_close(Instant::now()).unwrap();
    assert!(!session.note_stopped(1));
    assert_eq!(session.conversation().tool_timings.len(), 1);
    assert!(session.note_stopped(2));
    assert!(session.conversation().tool_timings.is_empty());
    assert!(!session.note_stopped(2));
}

#[test]
fn tool_timing_replaced_detached_projection_retains_only_tool_identity() {
    let mut session = resource("timed");
    session.attach_runtime(1).unwrap();
    let now = Instant::now();
    session.apply_session_event_at((start("launch")).into(), now);
    let mut event = end("launch", false);
    if let PiEvent::ToolEnd { result, .. } = &mut event {
        *result = json!({"details":{"task":{"id":"background","name":"build","status":"running"}}});
    }
    session.apply_session_event_at((event).into(), now + Duration::from_secs(3));
    assert!(!session.conversation().activities.contains_key("launch"));
    assert!(
        !session
            .conversation()
            .tool_timings
            .contains_key("background-task:background")
    );
    assert_eq!(
        session.conversation().tool_timings["launch"].timing,
        ActivityTiming::Completed {
            elapsed: Duration::from_secs(3)
        }
    );
}

#[test]
fn tool_timing_interrupted_id_cannot_be_reused_in_a_new_generation() {
    let mut session = resource("timed");
    session.attach_runtime(1).unwrap();
    let now = Instant::now();
    session.apply_session_event_at((start("a")).into(), now);
    session.note_exit(Some(1));
    session.attach_runtime(2).unwrap();
    session.apply_session_event_at((start("a")).into(), now + Duration::from_secs(10));
    session.apply_session_event_at((end("a", false)).into(), now + Duration::from_secs(11));
    assert!(session.conversation().tool_timings.is_empty());
    session.apply_session_event_at((start("b")).into(), now + Duration::from_secs(12));
    session.set_runtime_state(RuntimeState::Crashed {
        reason: "lost".into(),
    });
    assert!(session.conversation().tool_timings.is_empty());
}
