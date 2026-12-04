//! Source execution wins over event observations and never borrows response time.
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use octarium_domain::session::{
    activity::{ActivityTiming, ObservedToolTiming},
    message::MessageDuration,
};

use super::*;

fn call() -> TimelineItem {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::ToolCall {
            id: "call".into(),
            name: "read".into(),
            arguments: json!({"path":"timing.txt"}).into(),
            argument_buffer: String::new(),
        }],
        json!({}),
    );
    message.reported_duration = Some(MessageDuration::Response(Duration::from_secs(120)));
    TimelineItem::Message(message)
}
fn result(duration: Option<Duration>, name: Option<&str>) -> TimelineItem {
    let mut message = NormalizedMessage::new(
        MessageRole::ToolResult,
        vec![ContentBlock::Text("exact output".into())],
        json!({"opaque":"no schema"}),
    );
    message.tool_call_id = Some("call".into());
    message.tool_name = name.map(str::to_owned);
    message.reported_duration = duration.map(MessageDuration::ToolExecution);
    TimelineItem::HistoryMessage(message)
}
fn timing(p: &Presentation) -> Option<ActivityTiming> {
    let DisplayBody::Information(info) = &p.rows[0].body else {
        panic!("tool")
    };
    info.timing
}

#[test]
fn source_duration_committed_tool_result_wins_over_event_and_local_and_survives_fresh_open() {
    let source = Duration::from_millis(57321);
    let timeline = vec![call(), result(Some(source), Some("read"))];
    let mut activity = ActivityItem::new(
        "call".into(),
        "read".into(),
        crate::domain::ActivityKind::Tool,
        crate::domain::ActivityState::Succeeded,
        None,
    );
    activity.execution_duration = Some(Duration::from_secs(19));
    let mut activities = BTreeMap::from([("call".into(), activity)]);
    let local = BTreeMap::from([(
        "call".into(),
        ObservedToolTiming {
            tool_name: "read".into(),
            timing: ActivityTiming::Completed {
                elapsed: Duration::from_secs(3),
            },
        },
    )]);
    let mut input = read(&timeline, &activities);
    input.tool_timings = Some(&local);
    let mut p = Presentation::default();
    p.update_read(input, |_, _| true);
    assert_eq!(p.rows.len(), 1);
    assert_eq!(
        timing(&p),
        Some(ActivityTiming::Reported { elapsed: source })
    );
    let key = p.rows[0].key;
    activities.clear();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        timing(&p),
        Some(ActivityTiming::Reported { elapsed: source })
    );
    assert_eq!(p.rows[0].key, key);
    let mut reopened = Presentation::default();
    reopened.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        timing(&reopened),
        Some(ActivityTiming::Reported { elapsed: source })
    );
}

#[test]
fn source_duration_terminal_event_updates_header_only_and_clears_without_a_fabricated_zero() {
    let timeline = vec![call()];
    let mut activity = ActivityItem::new(
        "call".into(),
        "read".into(),
        crate::domain::ActivityKind::Tool,
        crate::domain::ActivityState::Succeeded,
        None,
    );
    activity.execution_duration = Some(Duration::from_secs(57));
    let mut activities = BTreeMap::from([("call".into(), activity)]);
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        timing(&p),
        Some(ActivityTiming::Reported {
            elapsed: Duration::from_secs(57)
        })
    );
    let (formatted, matched, key) = (p.formatted_atoms, p.matched_atoms, p.rows[0].key);
    activities.get_mut("call").unwrap().execution_duration = Some(Duration::ZERO);
    assert!(p.update_read(read(&timeline, &activities), |_, _| true));
    assert_eq!(
        timing(&p),
        Some(ActivityTiming::Reported {
            elapsed: Duration::ZERO
        })
    );
    assert_eq!(
        (p.formatted_atoms, p.matched_atoms, p.rows[0].key),
        (formatted, matched, key)
    );
    activities.get_mut("call").unwrap().execution_duration = None;
    assert!(p.update_read(read(&timeline, &activities), |_, _| true));
    assert_eq!(timing(&p), None);
    assert!(!p.update_read(read(&timeline, &activities), |_, _| true));
}

#[test]
fn source_duration_absent_does_not_infer_from_response_or_wrong_tool_and_preserves_local() {
    let timeline = vec![call()];
    let mut activities = BTreeMap::new();
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        timing(&p),
        None,
        "assistant response duration is not tool execution"
    );
    let local = BTreeMap::from([(
        "call".into(),
        ObservedToolTiming {
            tool_name: "read".into(),
            timing: ActivityTiming::Running {
                started_at: Instant::now(),
            },
        },
    )]);
    let mut input = read(&timeline, &activities);
    input.tool_timings = Some(&local);
    p.update_read(input, |_, _| true);
    assert_eq!(timing(&p), Some(local["call"].timing));
    let mut wrong = ActivityItem::new(
        "call".into(),
        "bash".into(),
        crate::domain::ActivityKind::Tool,
        crate::domain::ActivityState::Succeeded,
        None,
    );
    wrong.execution_duration = Some(Duration::from_secs(57));
    activities.insert("call".into(), wrong);
    let streaming_phase = ConversationPhase::Streaming;
    let mut input = read(&timeline, &activities);
    input.tool_timings = Some(&local);
    input.phase = &streaming_phase;
    p.update_read(input, |_, _| true);
    assert_eq!(
        timing(&p),
        Some(local["call"].timing),
        "name mismatch cannot borrow source completion"
    );
}

#[test]
fn source_duration_distinct_duplicate_invocations_keep_message_owned_times_and_omit_sidecar() {
    let timeline = vec![
        call(),
        result(Some(Duration::from_secs(7)), Some("read")),
        call(),
        result(None, Some("read")),
    ];
    let mut a = ActivityItem::new(
        "call".into(),
        "read".into(),
        crate::domain::ActivityKind::Tool,
        crate::domain::ActivityState::Succeeded,
        None,
    );
    a.execution_duration = Some(Duration::from_secs(99));
    let activities = BTreeMap::from([("call".into(), a)]);
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(p.rows.len(), 4, "ambiguous IDs never form a pair");
    let timers = p
        .rows
        .iter()
        .filter_map(|r| match &r.body {
            DisplayBody::Information(i) => Some(i.timing),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        timers,
        [
            None,
            Some(ActivityTiming::Reported {
                elapsed: Duration::from_secs(7)
            }),
            None,
            None
        ]
    );
}
