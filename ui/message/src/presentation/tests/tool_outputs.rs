//! Partial-output observation through the real borrowed projection path.
use std::collections::BTreeMap;

use octarium_domain::{
    ActivityItem, ActivityKind, ActivityState, ConversationPhase, StreamingMessage, TimelineItem,
    session::{
        message::{ContentBlock, MessageRole, NormalizedMessage},
        projection::StreamingBlock,
        provenance::StreamEpoch,
    },
};
use serde_json::json;

use super::read;
use crate::{
    presentation::{DisplayBody, Presentation, SectionKind},
    transcript_input::{TranscriptRead, TranscriptRevision},
};

fn call(id: &str) -> TimelineItem {
    TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::ToolCall {
            id: id.into(),
            name: "read".into(),
            arguments: json!({"path":"synthetic.rs"}).into(),
            argument_buffer: String::new(),
        }],
        json!({}),
    ))
}

fn result(id: &str) -> TimelineItem {
    let mut message = NormalizedMessage::new(
        MessageRole::ToolResult,
        vec![ContentBlock::Text("authoritative final output".into())],
        json!({}),
    );
    message.tool_call_id = Some(id.into());
    message.tool_name = Some("read".into());
    message.state = Some(ActivityState::Succeeded);
    TimelineItem::Message(message)
}

fn activity(id: &str, state: ActivityState, text: Option<&str>) -> ActivityItem {
    let mut activity = ActivityItem::new(
        id.into(),
        "read".into(),
        ActivityKind::Tool,
        state,
        text.map(|text| json!({"content":[{"type":"text","text":text}]})),
    );
    activity.output = text.map(|text| vec![ContentBlock::Text(text.into())]);
    activity
}

fn output(presentation: &Presentation) -> String {
    presentation
        .rows
        .iter()
        .filter_map(|row| match &row.body {
            DisplayBody::Information(info) => Some(info),
            _ => None,
        })
        .flat_map(|info| &info.sections)
        .filter(|section| section.kind == SectionKind::Output)
        .flat_map(|section| &section.contents)
        .map(|content| content.text.as_ref())
        .collect::<Vec<_>>()
        .join("\n")
}

const PROSE_EPOCH: StreamEpoch = StreamEpoch {
    epoch: 1,
    generation: Some(1),
    producer_message_id: None,
    role: MessageRole::Assistant,
    tool_call_id: None,
    tool_name: None,
    is_error: false,
};

#[test]
fn activity_invocation_with_conflicting_name_remains_visible() {
    use octarium_domain::session::{event::SessionEvent, projection::ConversationState};
    for source in ["call", "result", "stream"] {
        let mut state = ConversationState::default();
        match source {
            "call" => state.timeline.push(call("shared")),
            "result" => state.timeline.push(result("shared")),
            _ => {
                let TimelineItem::Message(message) = call("shared") else {
                    unreachable!()
                };
                state.apply(SessionEvent::MessageStart { message });
            }
        }
        let mut p = Presentation::default();
        let mut input = read(&state.timeline, &state.activities);
        input.streaming = state.streaming.as_ref();
        p.update_read(input, |_, _| true);
        let old_key = p.rows[0].key;
        state.apply(SessionEvent::ToolStart {
            tool_call_id: "shared".into(),
            tool_name: "write".into(),
            args: json!({"path":"new.rs"}),
        });
        state.apply(SessionEvent::ToolOutputUpdated {
            tool_call_id: "shared".into(),
            tool_name: "write".into(),
            blocks: vec![ContentBlock::Text("new output".into())],
            final_output: false,
        });
        let mut input = read(&state.timeline, &state.activities);
        input.streaming = state.streaming.as_ref();
        assert!(p.update_read(input, |_, _| true));
        assert_eq!(p.rows.len(), 2, "{source}: preserve both identities");
        let new = p.rows.iter().find(|row| matches!(&row.body, DisplayBody::Information(info) if info.label.as_deref()==Some("write"))).unwrap();
        assert_ne!(new.key, old_key);
        let DisplayBody::Information(info) = &new.body else {
            unreachable!()
        };
        assert_eq!(info.state, Some(ActivityState::Running));
        assert!(
            info.sections
                .iter()
                .flat_map(|s| &s.contents)
                .any(|c| c.text.contains("new.rs"))
        );
        assert!(
            info.sections
                .iter()
                .flat_map(|s| &s.contents)
                .any(|c| c.text.contains("new output"))
        );
        let old = p.rows.iter().find(|row| row.key == old_key).unwrap();
        let DisplayBody::Information(info) = &old.body else {
            unreachable!()
        };
        assert!(
            !info
                .sections
                .iter()
                .flat_map(|s| &s.contents)
                .any(|c| c.text.contains("new output"))
        );
    }
}

#[test]
fn new_tool_start_replaces_arguments_and_disclosure_even_for_equal_names_and_args() {
    use octarium_domain::session::{event::SessionEvent, projection::ConversationState};
    for (end_first, next_path) in [(false, "new.rs"), (true, "new.rs"), (false, "old.rs")] {
        let mut state = ConversationState::default();
        let start = |path: &str| SessionEvent::ToolStart {
            tool_call_id: "reused".into(),
            tool_name: "read".into(),
            args: json!({"path":path}),
        };
        state.apply(start("old.rs"));
        let mut p = Presentation::default();
        p.update_read(read(&state.timeline, &state.activities), |_, _| true);
        let old_key = p.rows[0].key;
        if end_first {
            state.apply(SessionEvent::ToolEnd {
                tool_call_id: "reused".into(),
                tool_name: "read".into(),
                state: ActivityState::Succeeded,
                result: json!({}),
                is_error: false,
                execution_duration: None,
                projection: None,
            });
            p.update_read(read(&state.timeline, &state.activities), |_, _| true);
        }
        // Retaining old snapshots cannot make a subsequent start reuse their identity.
        let _retained = state.clone();
        state.apply(start(next_path));
        let input = read(&state.timeline, &state.activities);
        assert!(
            p.tool_states_changed(input),
            "new start must pass the host sync gate"
        );
        assert!(p.update_read(input, |_, _| true));
        assert_eq!(p.rows.len(), 1);
        assert_ne!(p.rows[0].key.disclosure(), old_key.disclosure());
        let DisplayBody::Information(info) = &p.rows[0].body else {
            unreachable!()
        };
        let input = info
            .sections
            .iter()
            .filter(|s| s.kind == SectionKind::Input)
            .flat_map(|s| &s.contents)
            .map(|c| c.text.as_ref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(input.contains(next_path));
        if next_path != "old.rs" {
            assert!(!input.contains("old.rs"));
        }
        assert!(!p.tool_states_changed(read(&state.timeline, &state.activities)));
        assert!(!p.update_read(read(&state.timeline, &state.activities), |_, _| true));
    }
}

fn stream_read<'a>(
    timeline: &'a [TimelineItem],
    activities: &'a BTreeMap<String, ActivityItem>,
    streaming: &'a StreamingMessage,
    stream_revision: u64,
) -> TranscriptRead<'a> {
    let mut input = read(timeline, activities);
    input.streaming = Some(streaming);
    input.phase = &ConversationPhase::Streaming;
    input.active = Some(&PROSE_EPOCH);
    input.stream = TranscriptRevision::Canonical(stream_revision);
    input
}

#[test]
fn tool_outputs_cache_only_live_partial_consumers_and_ignore_unrelated_latest() {
    let timeline = vec![call("live"), call("done"), result("done"), call("queued")];
    let large = "irrelevant completed output".repeat(8_192);
    let mut activities = BTreeMap::from([
        (
            "live".into(),
            activity("live", ActivityState::Running, Some("partial")),
        ),
        (
            "done".into(),
            activity("done", ActivityState::Succeeded, Some(&large)),
        ),
        (
            "queued".into(),
            activity("queued", ActivityState::Queued, Some(&large)),
        ),
        (
            "absent".into(),
            activity("absent", ActivityState::Running, Some(&large)),
        ),
    ]);
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        p.observed_tool_outputs.len(),
        1,
        "only the live partial consumer needs a snapshot"
    );
    assert!(p.observed_tool_outputs.contains_key("live"));
    let rows = p.rows.clone();
    activities.get_mut("done").unwrap().latest = Some(json!({"content":"changed final activity"}));
    activities.get_mut("queued").unwrap().latest = None;
    activities.get_mut("absent").unwrap().latest = None;
    assert!(!p.tool_states_changed(read(&timeline, &activities)));
    assert!(!p.update_read(read(&timeline, &activities), |_, _| true));
    assert_eq!(p.rows, rows);
    assert!(output(&p).contains("authoritative final output"));
}

#[test]
fn tool_outputs_prose_tokens_do_not_refresh_or_copy_partial_snapshots() {
    let timeline = vec![call("live")];
    let activities = BTreeMap::from([(
        "live".into(),
        activity("live", ActivityState::Running, Some("preserved partial")),
    )]);
    let mut stream = StreamingMessage::default();
    stream.blocks.insert(0, ContentBlock::Text("first".into()));
    let mut p = Presentation::default();
    p.update_read(stream_read(&timeline, &activities, &stream, 1), |_, _| true);
    let refreshes = p.tool_state_refreshes;
    let original = p.rows[0].clone();
    let formatted = p.formatted_atoms;
    let matched = p.matched_atoms;
    stream
        .blocks
        .insert(0, ContentBlock::Text("next prose token".into()));
    assert!(p.update_read(stream_read(&timeline, &activities, &stream, 2), |_, _| true));
    assert_eq!(
        p.tool_state_refreshes, refreshes,
        "prose-only changes must not force tool refresh"
    );
    assert_eq!(p.rows[0], original);
    assert_eq!(
        p.formatted_atoms,
        formatted + 1,
        "only the changed stream atom is formatted"
    );
    assert_eq!(
        p.matched_atoms, matched,
        "same-epoch prose must use the token fast path"
    );
    assert!(output(&p).contains("preserved partial"));
}

#[test]
fn tool_outputs_live_membership_follows_latest_and_activity_state() {
    let timeline = vec![call("live")];
    let mut activities = BTreeMap::from([(
        "live".into(),
        activity("live", ActivityState::Running, None),
    )]);
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(p.observed_tool_outputs.get("live"), Some(&(None, false)));
    let original_key = p.rows[0].key;
    let original_sources = p.rows[0].sources.clone();
    let formatted = p.formatted_atoms;
    for text in [Some("first partial"), Some("changed partial"), None] {
        activities.get_mut("live").unwrap().output = activity("live", ActivityState::Running, text)
            .output
            .clone();
        assert!(p.tool_states_changed(read(&timeline, &activities)));
        assert!(p.update_read(read(&timeline, &activities), |_, _| true));
        assert_eq!(output(&p), text.unwrap_or_default());
        assert_eq!(p.rows[0].key, original_key);
        assert_eq!(p.rows[0].sources, original_sources);
        assert_eq!(p.formatted_atoms, formatted);
        assert!(!p.tool_states_changed(read(&timeline, &activities)));
        assert!(!p.update_read(read(&timeline, &activities), |_, _| true));
    }
    for state in [
        ActivityState::Queued,
        ActivityState::WaitingForInput,
        ActivityState::Failed,
    ] {
        activities.insert(
            "live".into(),
            activity("live", state, Some("not a live partial")),
        );
        assert!(p.update_read(read(&timeline, &activities), |_, _| true));
        assert!(p.observed_tool_outputs.is_empty());
        assert_eq!(output(&p), "");
        activities.insert(
            "live".into(),
            activity("live", ActivityState::Running, Some("resumed")),
        );
        assert!(p.update_read(read(&timeline, &activities), |_, _| true));
        assert_eq!(output(&p), "resumed");
        assert_eq!(p.observed_tool_outputs.len(), 1);
    }
    activities.clear();
    assert!(p.update_read(read(&timeline, &activities), |_, _| true));
    assert!(p.observed_tool_outputs.is_empty());
    assert_eq!(output(&p), "");
}

#[test]
fn same_id_different_activity_identity_invalidates_cached_output_and_state() {
    let timeline = vec![call("live")];
    let mut activities = BTreeMap::from([(
        "live".into(),
        activity("live", ActivityState::Running, Some("original output")),
    )]);
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    let original_key = p.rows[0].key;
    assert_eq!(output(&p), "original output");
    activities.get_mut("live").unwrap().label = "different-tool".into();
    assert!(p.tool_states_changed(read(&timeline, &activities)));
    assert!(p.update_read(read(&timeline, &activities), |_, _| true));
    assert_eq!(p.rows[0].key, original_key);
    assert_eq!(output(&p), "");
    let DisplayBody::Information(info) = &p.rows[0].body else {
        panic!("tool row")
    };
    assert_ne!(info.state, Some(ActivityState::Running));
    assert!(!p.tool_states_changed(read(&timeline, &activities)));
    assert!(!p.update_read(read(&timeline, &activities), |_, _| true));
    activities.get_mut("live").unwrap().kind = ActivityKind::Bash;
    assert!(p.tool_states_changed(read(&timeline, &activities)));
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert!(!p.tool_states_changed(read(&timeline, &activities)));
}

#[test]
fn tool_outputs_topology_refreshes_consumers_and_releases_completed_or_ambiguous_ids() {
    let mut timeline = vec![call("live")];
    let activities = BTreeMap::from([(
        "live".into(),
        activity("live", ActivityState::Running, Some("stale partial")),
    )]);
    let mut p = Presentation::default();
    let apply = |p: &mut Presentation, timeline: &[TimelineItem], revision| {
        let mut input = read(timeline, &activities);
        input.sources = TranscriptRevision::Canonical(revision);
        p.update_read(input, |_, _| true);
    };
    apply(&mut p, &timeline, 1);
    assert_eq!(p.observed_tool_outputs.len(), 1);
    timeline.push(result("live"));
    apply(&mut p, &timeline, 2);
    assert!(p.observed_tool_outputs.is_empty());
    assert_eq!(output(&p), "authoritative final output");
    timeline.pop();
    apply(&mut p, &timeline, 3);
    assert_eq!(p.observed_tool_outputs.len(), 1);
    assert_eq!(output(&p), "stale partial");
    timeline.push(call("live"));
    apply(&mut p, &timeline, 4);
    assert!(
        p.observed_tool_outputs.is_empty(),
        "ambiguous IDs cannot consume latest"
    );
    timeline.clear();
    apply(&mut p, &timeline, 5);
    assert!(p.rows.is_empty());
    assert!(p.observed_tool_outputs.is_empty());
}

#[test]
fn tool_outputs_deferred_pair_observes_the_unsettled_call_once() {
    let timeline = vec![call("live"), result("live")];
    let mut activities = BTreeMap::from([(
        "live".into(),
        activity("live", ActivityState::Running, Some("first partial")),
    )]);
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| false);
    assert_eq!(p.rows.len(), 2);
    assert!(p.pending);
    assert_eq!(p.observed_tool_outputs.len(), 1);
    let final_row = p.rows[1].clone();
    activities.get_mut("live").unwrap().output =
        activity("live", ActivityState::Running, Some("new partial"))
            .output
            .clone();
    assert!(p.update_read(read(&timeline, &activities), |_, _| false));
    assert_eq!(
        p.rows[1], final_row,
        "partial updates cannot replace settled output"
    );
    assert!(output(&p).contains("new partial"));
    assert!(p.update_read(read(&timeline, &activities), |_, _| true));
    assert_eq!(p.rows.len(), 1);
    assert!(p.observed_tool_outputs.is_empty());
    assert_eq!(output(&p), "authoritative final output");
}

#[test]
fn tool_outputs_tool_argument_tokens_force_partial_reinstallation() {
    let timeline = vec![];
    let activities = BTreeMap::from([(
        "live".into(),
        activity("live", ActivityState::Running, Some("preserved partial")),
    )]);
    let mut stream = StreamingMessage::default();
    let block = |path| ContentBlock::ToolCall {
        id: "live".into(),
        name: "read".into(),
        arguments: json!({"path": path}).into(),
        argument_buffer: String::new(),
    };
    stream.blocks.insert(3, block("before.rs"));
    let mut p = Presentation::default();
    p.update_read(stream_read(&timeline, &activities, &stream, 1), |_, _| true);
    let refreshes = p.tool_state_refreshes;
    let key = p.rows[0].key;
    let matched = p.matched_atoms;
    stream.blocks.insert(3, block("after.rs"));
    assert!(p.update_read(stream_read(&timeline, &activities, &stream, 2), |_, _| true));
    assert_eq!(
        p.tool_state_refreshes,
        refreshes + 1,
        "changed tool rows still need refresh"
    );
    assert_eq!(p.rows[0].key, key);
    assert_eq!(p.matched_atoms, matched);
    assert_eq!(output(&p), "preserved partial");
}

#[test]
fn tool_outputs_stream_topology_initializes_new_consumers_without_activity_changes() {
    let timeline = vec![];
    let activities = BTreeMap::from([(
        "live".into(),
        activity("live", ActivityState::Running, Some("already running")),
    )]);
    let mut stream = StreamingMessage::default();
    stream
        .blocks
        .insert(0, ContentBlock::Text("initial prose".into()));
    let mut p = Presentation::default();
    p.update_read(stream_read(&timeline, &activities, &stream, 1), |_, _| true);
    assert!(p.observed_tool_outputs.is_empty());
    let refreshes = p.tool_state_refreshes;
    stream.blocks.insert(
        2,
        ContentBlock::ToolCall {
            id: "live".into(),
            name: "read".into(),
            arguments: json!({}).into(),
            argument_buffer: String::new(),
        },
    );
    assert!(p.update_read(stream_read(&timeline, &activities, &stream, 2), |_, _| true));
    assert_eq!(p.tool_state_refreshes, refreshes + 1);
    assert_eq!(p.observed_tool_outputs.len(), 1);
    assert_eq!(output(&p), "already running");
    stream.blocks.remove(&2);
    assert!(p.update_read(stream_read(&timeline, &activities, &stream, 3), |_, _| true));
    assert!(p.observed_tool_outputs.is_empty());
    assert_eq!(output(&p), "");
}

#[test]
fn tool_outputs_deferred_stream_result_remains_authoritative_over_activity_latest() {
    let timeline = vec![call("live")];
    let mut activities = BTreeMap::from([(
        "live".into(),
        activity("live", ActivityState::Running, Some("activity partial")),
    )]);
    let result_epoch = StreamEpoch {
        epoch: 2,
        generation: Some(1),
        producer_message_id: None,
        role: MessageRole::ToolResult,
        tool_call_id: Some("live".into()),
        tool_name: Some("read".into()),
        is_error: false,
    };
    let mut stream = StreamingMessage {
        state: Some(ActivityState::Running),
        ..Default::default()
    };
    stream
        .blocks
        .insert(0, ContentBlock::Text("stream result".into()));
    let mut p = Presentation::default();
    let mut input = stream_read(&timeline, &activities, &stream, 1);
    input.active = Some(&result_epoch);
    p.update_read(input, |_, _| false);
    assert_eq!(p.rows.len(), 2);
    assert_eq!(p.observed_tool_outputs.len(), 1);
    let result_row = p.rows[1].clone();
    activities.get_mut("live").unwrap().output = activity(
        "live",
        ActivityState::Running,
        Some("changed activity partial"),
    )
    .output
    .clone();
    let mut input = stream_read(&timeline, &activities, &stream, 1);
    input.active = Some(&result_epoch);
    assert!(p.update_read(input, |_, _| false));
    assert_eq!(
        p.rows[1], result_row,
        "Some(Running) stream result must not consume activity latest"
    );
    assert!(output(&p).contains("changed activity partial"));
    assert!(p.update_read(input, |_, _| true));
    assert_eq!(p.rows.len(), 1);
    assert!(p.observed_tool_outputs.is_empty());
    assert_eq!(output(&p), "stream result");
}
#[test]
fn tool_outputs_final_activity_output_and_facts_are_stable_across_stream_passes() {
    use octarium_domain::session::tool::{ToolCategory, ToolPresentation};
    for state in [ActivityState::Succeeded, ActivityState::Failed] {
        let mut activity = activity("live", state, Some("observed final"));
        activity.output_final = true;
        let mut facts = ToolPresentation::default();
        facts.category = ToolCategory::Execute;
        facts.command = Some("fixture".into());
        activity.presentation = Some(facts);
        let activities = BTreeMap::from([("live".into(), activity)]);
        let mut stream = StreamingMessage::default();
        stream.blocks.insert(
            0,
            ContentBlock::ToolCall {
                id: "live".into(),
                name: "read".into(),
                arguments: json!({"cwd":"/fixture"}).into(),
                argument_buffer: String::new(),
            },
        );
        let mut p = Presentation::default();
        assert!(p.update_read(stream_read(&[], &activities, &stream, 1), |_, _| true));
        assert_eq!(output(&p), "observed final");
        let rows = p.rows.clone();
        let revision = p.revision;
        assert!(
            !p.update_read(stream_read(&[], &activities, &stream, 1), |_, _| true),
            "identical final output must not re-notify observers"
        );
        assert_eq!(p.rows, rows);
        assert_eq!(p.revision, revision);
    }
}

#[test]
fn tool_outputs_live_tool_timing_is_stable_across_an_identical_stream_pass() {
    use std::time::Instant;

    use octarium_domain::session::activity::{ActivityTiming, ObservedToolTiming};

    let timeline = vec![];
    let activities = BTreeMap::from([(
        "live".into(),
        activity("live", ActivityState::Running, Some("streamed partial")),
    )]);
    let timings = BTreeMap::from([(
        "live".into(),
        ObservedToolTiming {
            tool_name: "read".into(),
            timing: ActivityTiming::Running {
                started_at: Instant::now(),
            },
        },
    )]);
    let mut stream = StreamingMessage::default();
    stream.blocks.insert(
        0,
        ContentBlock::ToolCall {
            id: "live".into(),
            name: "read".into(),
            arguments: json!({"path":"synthetic.rs"}).into(),
            argument_buffer: String::new(),
        },
    );
    let mut p = Presentation::default();
    let mut input = stream_read(&timeline, &activities, &stream, 1);
    input.tool_timings = Some(&timings);
    assert!(p.update_read(input, |_, _| true));
    assert!(
        matches!(&p.rows[0].body, DisplayBody::Information(info) if info.timing.is_some()),
        "the live tool row adopts the local observation timing"
    );
    let rows = p.rows.clone();
    let revision = p.revision;
    let refreshes = p.tool_state_refreshes;
    // A scroller observer pass repeats this exact input. Reporting a change
    // re-notifies the scroller that observed the pass, which re-enters the
    // same pass inside one effect flush and starves the frame which would
    // settle the deferred pairing.
    let mut input = stream_read(&timeline, &activities, &stream, 1);
    input.tool_timings = Some(&timings);
    assert!(
        !p.update_read(input, |_, _| true),
        "an identical stream pass must not report a change"
    );
    assert_eq!(p.rows, rows);
    assert_eq!(p.revision, revision);
    assert_eq!(p.tool_state_refreshes, refreshes);
}

/// Real reducer events reach the shared presenter without a fake tool message stream.
#[test]
fn activity_only_tools_are_visible_during_reasoning_and_reconcile_once() {
    use octarium_domain::session::{
        event::SessionEvent,
        projection::ConversationState,
        tool::{ToolCategory, ToolPresentation},
    };
    fn sync(p: &mut Presentation, state: &ConversationState, revision: u64) -> bool {
        let mut input = read(&state.timeline, &state.activities);
        input.streaming = state.streaming.as_ref();
        input.phase = &state.phase;
        input.sources = TranscriptRevision::Canonical(revision);
        input.stream = TranscriptRevision::Canonical(revision);
        p.update_read(input, |_, _| true)
    }
    fn tool_key(p: &Presentation, id: &str) -> super::super::DisplayKey {
        let index = p
            .tool_rows
            .iter()
            .find(|(_, other, _, _)| other == id)
            .unwrap()
            .0;
        p.rows[index].key
    }
    let mut state = ConversationState::default();
    let mut p = Presentation::default();
    state.apply(SessionEvent::MessageStart {
        message: NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Thinking("still reasoning".into())],
            json!({}),
        ),
    });
    for id in ["one", "two"] {
        state.apply(SessionEvent::ToolStart {
            tool_call_id: id.into(),
            tool_name: "read".into(),
            args: json!({"path":id}),
        });
        let mut facts = ToolPresentation::default();
        facts.category = ToolCategory::Read;
        facts.target = Some(id.into());
        state.apply(SessionEvent::ToolPresentationUpdated {
            tool_call_id: id.into(),
            tool_name: "read".into(),
            presentation: facts,
        });
    }
    assert!(state.timeline.is_empty());
    assert!(sync(&mut p, &state, 0));
    assert_eq!(p.rows.len(), 3);
    let one = tool_key(&p, "one");
    let two = tool_key(&p, "two");
    assert_ne!(one, two);
    assert_ne!(one.disclosure(), two.disclosure());
    for id in ["one", "two"] {
        let row = p
            .rows
            .iter()
            .find(|row| row.key == tool_key(&p, id))
            .unwrap();
        let DisplayBody::Information(info) = &row.body else {
            panic!("tool row")
        };
        assert_eq!(info.state, Some(ActivityState::Running));
        assert_eq!(info.summary.target.as_deref(), Some(id));
        assert!(
            info.sections
                .iter()
                .flat_map(|section| &section.contents)
                .any(|content| content.text.contains(id))
        );
    }
    for (sequence, id) in ["two", "one", "two"].into_iter().enumerate() {
        state.apply(SessionEvent::ToolUpdate {
            tool_call_id: id.into(),
            tool_name: "read".into(),
            partial_result: json!({"notArguments":true}),
        });
        state.apply(SessionEvent::ToolOutputUpdated {
            tool_call_id: id.into(),
            tool_name: "read".into(),
            blocks: vec![ContentBlock::Text(format!("{id} partial {sequence}"))],
            final_output: false,
        });
        sync(&mut p, &state, 0);
        assert_eq!(tool_key(&p, "one"), one);
        assert_eq!(tool_key(&p, "two"), two);
        let input = p
            .rows
            .iter()
            .filter_map(|row| match &row.body {
                DisplayBody::Information(info) => Some(info),
                _ => None,
            })
            .flat_map(|info| &info.sections)
            .filter(|section| section.kind == SectionKind::Input)
            .flat_map(|section| &section.contents)
            .map(|content| content.text.as_ref())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(input.contains("path"));
        assert!(!input.contains("notArguments"));
        assert!(output(&p).contains(&format!("{id} partial {sequence}")));
        assert!(
            !sync(&mut p, &state, 0),
            "unchanged observations must quiesce"
        );
    }
    // Canonical completion owns output; exact ID and name inherit disclosure.
    for (revision, id, expected) in [(1, "one", one), (2, "two", two)] {
        state.apply(SessionEvent::ToolEnd {
            tool_call_id: id.into(),
            tool_name: "read".into(),
            state: ActivityState::Succeeded,
            result: json!({}),
            is_error: false,
            execution_duration: None,
            projection: None,
        });
        for (part, item) in [("call", call(id)), ("result", result(id))] {
            let TimelineItem::Message(message) = item else {
                unreachable!()
            };
            state.apply(SessionEvent::EntryAppended {
                entry: octarium_domain::session::history::SessionEntry {
                    meta: octarium_domain::session::history::EntryMeta::new(
                        Some(format!("{id}:{part}")),
                        None,
                        None,
                        json!({}),
                    ),
                    kind: octarium_domain::session::history::SessionEntryKind::Message(message),
                },
            });
        }
        sync(&mut p, &state, revision);
        assert_eq!(tool_key(&p, id), expected);
        assert_eq!(
            p.tool_rows.len(),
            2,
            "canonical and activity rows must not duplicate"
        );
        assert_eq!(p.rows.len(), 3);
        assert!(!sync(&mut p, &state, revision));
    }
    assert!(!output(&p).contains("partial"));
    assert!(
        state.streaming.as_ref().unwrap().blocks.values().any(
            |block| matches!(block, StreamingBlock::Thinking(text) if text == "still reasoning")
        )
    );
}
