use octarium_domain::{TimelineItem, session::message::ExtensionMethod};

use super::*;

fn durations(resource: &SessionResource) -> Vec<Duration> {
    resource
        .conversation()
        .timeline
        .iter()
        .filter_map(|item| match item {
            TimelineItem::WorkDuration(elapsed) => Some(*elapsed),
            _ => None,
        })
        .collect()
}

#[test]
fn work_time_keeps_one_start_across_turns_retries_and_compaction_until_settlement() {
    let mut session = resource("timed");
    let start = Instant::now();
    for (second, event) in [
        (0, PiEvent::AgentStart),
        (2, PiEvent::TurnStart),
        (3, PiEvent::RetryStart { raw: json!({}) }),
        (
            5,
            PiEvent::RetryEnd {
                success: true,
                raw: json!({}),
            },
        ),
        (7, PiEvent::CompactionStart { raw: json!({}) }),
        (10, PiEvent::AgentEnd { will_retry: false }),
    ] {
        session.apply_session_event_at((event).into(), start + Duration::from_secs(second));
        assert_eq!(session.conversation().work_started_at, Some(start));
        assert!(durations(&session).is_empty());
    }
    session.apply_session_event_at(
        (PiEvent::AgentSettled).into(),
        start + Duration::from_secs(1742),
    );
    assert_eq!(session.conversation().work_started_at, None);
    assert_eq!(durations(&session), vec![Duration::from_secs(1742)]);
    session.apply_session_event_at(
        (PiEvent::AgentSettled).into(),
        start + Duration::from_secs(1800),
    );
    assert_eq!(durations(&session).len(), 1);
    session.apply_session_event_at(
        (PiEvent::AgentStart).into(),
        start + Duration::from_secs(1810),
    );
    session.apply_session_event_at(
        (PiEvent::AgentSettled).into(),
        start + Duration::from_secs(1815),
    );
    assert_eq!(
        durations(&session),
        vec![Duration::from_secs(1742), Duration::from_secs(5)]
    );
}

#[test]
fn work_time_pauses_for_input_and_starts_fresh_on_the_real_resume_setter() {
    let mut session = resource("waiting");
    let start = Instant::now();
    session.apply_session_event_at((PiEvent::AgentStart).into(), start);
    let request = octarium_domain::session::message::ExtensionRequest {
        id: "input".into(),
        method: ExtensionMethod::Confirm,
        title: None,
        message: None,
        options: vec![],
        placeholder: None,
        prefill: None,
        timeout_ms: None,
        raw: json!({}),
    };
    session.apply_session_event_at(
        (PiEvent::ExtensionRequest(request)).into(),
        start + Duration::from_secs(2),
    );
    assert_eq!(durations(&session), vec![Duration::from_secs(2)]);
    assert_eq!(session.conversation().work_started_at, None);
    session.set_runtime_state(RuntimeState::Running);
    let resumed = session
        .conversation()
        .work_started_at
        .expect("the admitted reply setter starts timing");
    session.apply_session_event_at(
        (PiEvent::AgentSettled).into(),
        resumed + Duration::from_secs(5),
    );
    assert_eq!(
        durations(&session),
        vec![Duration::from_secs(2), Duration::from_secs(5)]
    );
}

#[test]
fn work_time_rejects_foreign_or_stale_starts_and_finishes_once_on_process_loss() {
    let mut session = resource("owner");
    session.attach_runtime(3).unwrap();
    for (id, generation) in [("other", 3), ("owner", 2)] {
        assert!(matches!(
            session.route_runtime_event((pi_event(id, generation, PiEvent::AgentStart)).into()),
            RoutedEvent::Rejected(_)
        ));
        assert_eq!(session.conversation().work_started_at, None);
    }
    session.apply_session_event_at(
        (PiEvent::AgentStart).into(),
        Instant::now() - Duration::from_secs(10),
    );
    session.note_exit(Some(1));
    assert_eq!(session.conversation().work_started_at, None);
    assert!(durations(&session)[0] >= Duration::from_secs(10));
    session.note_exit(Some(1));
    assert_eq!(durations(&session).len(), 1);
}

#[test]
fn work_time_keeps_running_until_matching_stop_ack_and_finishes_once() {
    let mut session = resource("owner");
    session.attach_runtime(3).unwrap();
    let start = Instant::now() - Duration::from_secs(10);
    session.apply_session_event_at((PiEvent::AgentStart).into(), start);
    let now = Instant::now();
    assert_eq!(session.request_close(now), CloseRequest::AwaitDecision);
    assert_eq!(
        session.confirm_stop_and_close(now).unwrap(),
        StopDirective::Stop { generation: 3 }
    );
    assert_eq!(session.runtime_state(), &RuntimeState::Stopping);
    session.set_runtime_state(RuntimeState::Stopping);
    assert_eq!(session.conversation().work_started_at, Some(start));
    assert!(durations(&session).is_empty());
    assert!(!session.note_stopped(2));
    assert!(session.has_runtime());
    assert!(!session.is_disposed());
    assert_eq!(session.conversation().work_started_at, Some(start));
    assert!(durations(&session).is_empty());
    assert!(session.note_stopped(3));
    assert!(session.is_disposed());
    assert!(!session.has_runtime());
    assert_eq!(session.conversation().work_started_at, None);
    let finished = durations(&session);
    assert_eq!(finished.len(), 1);
    assert!(finished[0] >= Duration::from_secs(10));
    assert!(!session.note_stopped(3));
    assert_eq!(durations(&session), finished);
}
