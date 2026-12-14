//! Exact producer ownership is required across switched native message slots.
use octarium_domain::ActivityState;

use super::*;
use crate::domain::session::{
    projection::StreamingMessage,
    provenance::{BlockIdentity, CompletionHandoff, StreamEpoch},
};

fn epoch(id: &str, number: u64) -> StreamEpoch {
    StreamEpoch {
        epoch: number,
        generation: Some(1),
        producer_message_id: Some(id.into()),
        role: MessageRole::Assistant,
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    }
}

#[test]
fn native_stream_switch_and_completion_keep_only_exact_producer_keys() {
    let activities = BTreeMap::new();
    let a = epoch("a", 1);
    let b = epoch("b", 2);
    let mut p = Presentation::default();
    let mut keys = vec![];
    for (sequence, owner) in [&a, &b, &a].into_iter().enumerate() {
        let stream = StreamingMessage {
            blocks: BTreeMap::from([(0, ContentBlock::Thinking("same".into()))]).into(),
            ..Default::default()
        };
        let mut input = read(&[], &activities);
        input.streaming = Some(&stream);
        input.active = Some(owner);
        input.stream = TranscriptRevision::Canonical(sequence as u64);
        p.update_read(input, |_, _| true);
        keys.push(p.rows[0].key);
    }
    assert_ne!(keys[0], keys[1]);
    assert_eq!(keys[0], keys[2]);
    // B can finish while A occupies the single live slot.
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Thinking("same".into())],
        json!({}),
    );
    message.producer_message_id = Some("b".into());
    let timeline = [TimelineItem::Message(message)];
    let handoffs = [CompletionHandoff {
        stream: b,
        timeline_index: 0,
        blocks: BTreeMap::from([(0, BlockIdentity::Thinking)]),
    }];
    let mut input = read(&timeline, &activities);
    input.sources = TranscriptRevision::Canonical(1);
    input.stream = TranscriptRevision::Canonical(3);
    input.completed = &handoffs;
    p.update_read(input, |_, _| true);
    assert_eq!(p.rows[0].key, keys[1]);
    assert_eq!(p.rows[0].sources[0].timeline_index, Some(0));
}

#[test]
fn stream_only_producer_eviction_also_releases_derived_keys_and_bodies() {
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    for sequence in 1..=300 {
        let owner = epoch(&format!("producer-{sequence}"), sequence);
        let stream = StreamingMessage {
            blocks: BTreeMap::from([(
                0,
                ContentBlock::Text("before <think>reason</think> after".into()),
            )])
            .into(),
            ..Default::default()
        };
        let mut input = read(&[], &activities);
        input.streaming = Some(&stream);
        input.active = Some(&owner);
        input.stream = TranscriptRevision::Canonical(sequence);
        p.update_read(input, |_, _| true);
    }
    assert_eq!(p.parked_streams.len(), 128);
    assert!(
        !p.thinking_keys.is_empty(),
        "fixture must allocate derived identities"
    );
    assert!(p.thinking_keys.len() <= (128 + 1) * 2);
    assert!(
        p.thinking_cache.len() <= 1,
        "parked drafts cannot retain formatted bodies"
    );
}

#[test]
fn conflicting_producer_cannot_inherit_keys_from_an_equal_epoch_handoff() {
    let activities = BTreeMap::new();
    let owner = epoch("a", 1);
    let stream = StreamingMessage {
        blocks: BTreeMap::from([(0, ContentBlock::Thinking("same".into()))]).into(),
        ..Default::default()
    };
    let mut p = Presentation::default();
    let mut input = read(&[], &activities);
    input.streaming = Some(&stream);
    input.active = Some(&owner);
    input.stream = TranscriptRevision::Canonical(1);
    p.update_read(input, |_, _| true);
    let key = p.rows[0].key;
    let mut final_message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Thinking("same".into())],
        json!({}),
    );
    final_message.producer_message_id = Some("b".into());
    let timeline = [TimelineItem::Message(final_message)];
    let handoffs = [CompletionHandoff {
        stream: owner,
        timeline_index: 0,
        blocks: BTreeMap::from([(0, BlockIdentity::Thinking)]),
    }];
    let mut input = read(&timeline, &activities);
    input.sources = TranscriptRevision::Canonical(2);
    input.stream = TranscriptRevision::Canonical(2);
    input.completed = &handoffs;
    p.update_read(input, |_, _| true);
    assert_ne!(p.rows[0].key, key);
}

#[test]
fn parallel_tools_keep_first_observation_order_through_reverse_completion() {
    use octarium_domain::session::{event::SessionEvent, projection::ConversationState};
    let mut state = ConversationState::default();
    let mut p = Presentation::default();
    let mut keys = vec![];
    for (revision, id) in ["z", "a"].into_iter().enumerate() {
        state.apply(SessionEvent::ToolStart {
            tool_call_id: id.into(),
            tool_name: "read".into(),
            args: json!({"path":id}),
        });
        let mut input = read(&state.timeline, &state.activities);
        input.sources = TranscriptRevision::Canonical(revision as u64);
        p.update_read(input, |_, _| true);
        keys = p.rows.iter().map(|row| row.key).collect();
    }
    let first_keys = keys;
    assert_eq!(
        p.tool_rows
            .iter()
            .map(|(index, id, _, _)| (*index, id.as_str()))
            .collect::<BTreeMap<_, _>>()
            .into_values()
            .collect::<Vec<_>>(),
        vec!["z", "a"]
    );
    for (sequence, id) in ["a", "z"].into_iter().enumerate() {
        state.apply(SessionEvent::ToolEnd {
            state: ActivityState::Succeeded,
            tool_call_id: id.into(),
            tool_name: "read".into(),
            result: json!({}),
            is_error: false,
            execution_duration: None,
            projection: None,
        });
        let call = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::ToolCall {
                id: id.into(),
                name: "read".into(),
                arguments: json!({"path":id}).into(),
                argument_buffer: String::new(),
            }],
            json!({}),
        );
        let mut result = NormalizedMessage::new(
            MessageRole::ToolResult,
            vec![ContentBlock::Text(format!("{id} done"))],
            json!({}),
        );
        result.tool_call_id = Some(id.into());
        result.tool_name = Some("read".into());
        result.state = Some(ActivityState::Succeeded);
        state
            .timeline
            .extend([TimelineItem::Message(call), TimelineItem::Message(result)]);
        let mut input = read(&state.timeline, &state.activities);
        input.sources = TranscriptRevision::Canonical(3 + sequence as u64);
        p.update_read(input, |_, _| true);
        assert_eq!(
            p.rows.iter().map(|row| row.key).collect::<Vec<_>>(),
            first_keys
        );
        let ordered = p
            .tool_rows
            .iter()
            .map(|(index, id, _, _)| (*index, id.as_str()))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(ordered.into_values().collect::<Vec<_>>(), vec!["z", "a"]);
    }
    // Display order never rewrites the authoritative completion-order timeline.
    assert!(
        matches!(&state.timeline[0], TimelineItem::Message(message) if matches!(&message.blocks[0], ContentBlock::ToolCall {id,..} if id=="a"))
    );
}

#[test]
fn running_tool_stays_between_messages_instead_of_following_the_stream_tail() {
    use octarium_domain::session::{event::SessionEvent, projection::ConversationState};
    let mut state = ConversationState::default();
    let mut p = Presentation::default();
    let text = |id: &str| {
        let mut message = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(id.into())],
            json!({}),
        );
        message.producer_message_id = Some(id.into());
        message
    };
    state.apply(SessionEvent::MessageStart {
        message: text("before"),
    });
    state.apply(SessionEvent::MessageEnd {
        message: text("before"),
    });
    state.apply(SessionEvent::ToolStart {
        tool_call_id: "middle".into(),
        tool_name: "read".into(),
        args: json!({"path":"file"}),
    });
    state.apply(SessionEvent::MessageStart {
        message: text("after"),
    });
    state.apply(SessionEvent::MessageEnd {
        message: text("after"),
    });
    let mut input = read(&state.timeline, &state.activities);
    input.sources = TranscriptRevision::Canonical(1);
    p.update_read(input, |_, _| true);
    assert_eq!(
        p.tool_rows[0].0, 1,
        "the running tool must stay before later prose"
    );
    assert_eq!(
        state.timeline.len(),
        2,
        "display placement must not rewrite history"
    );
}

#[test]
fn native_child_change_cannot_reuse_equal_producer_or_epoch() {
    let activities = BTreeMap::new();
    let owner = epoch("same", 1);
    let stream = StreamingMessage {
        blocks: BTreeMap::from([(0, ContentBlock::Thinking("same".into()))]).into(),
        ..Default::default()
    };
    let mut p = Presentation::default();
    let mut keys = vec![];
    for identity in ["child-a", "child-b"] {
        let mut input = read(&[], &activities);
        input.sources = TranscriptRevision::Child {
            identity,
            evidence: "same",
        };
        input.streaming = Some(&stream);
        input.active = Some(&owner);
        input.stream = TranscriptRevision::Child {
            identity,
            evidence: "same",
        };
        p.update_read(input, |_, _| true);
        keys.push(p.rows[0].key);
    }
    assert_ne!(keys[0], keys[1]);
}

#[test]
fn opaque_json_uses_existing_disclosure_without_losing_source() {
    let payload = json!({"opaque":{"nested":[1,2,3]},"text":"exact"});
    let timeline = [TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Unknown(payload.clone().into())],
        json!({}),
    ))];
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    let DisplayBody::Information(info) = &p.rows[0].body else {
        panic!("information")
    };
    assert_eq!(info.kind, InformationKind::Raw);
    assert!(info.kind.supports_disclosure());
    assert!(info.expandable);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&info.sections[0].contents[0].text).unwrap(),
        payload
    );
}

#[test]
fn work_timer_hands_off_display_key_to_trailing_work_duration() {
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    let timeline = [TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("hello".into())],
        json!({}),
    ))];
    let mut input = read(&timeline, &activities);
    input.sources = TranscriptRevision::Canonical(1);
    input.work_started_at = Some(std::time::Instant::now());
    p.update_read(input, |_, _| true);

    assert!(matches!(
        p.rows.last().map(|r| &r.body),
        Some(DisplayBody::LiveWorkTimer)
    ));
    let timer_key = p.rows.last().unwrap().key;

    let finished_timeline = [
        timeline[0].clone(),
        TimelineItem::WorkDuration(std::time::Duration::from_secs(2)),
    ];
    let mut settled = read(&finished_timeline, &activities);
    settled.sources = TranscriptRevision::Canonical(2);
    settled.work_started_at = None;
    p.update_read(settled, |_, _| true);

    let last = p.rows.last().unwrap();
    assert!(matches!(last.body, DisplayBody::WorkDuration(_)));
    assert_eq!(
        last.key, timer_key,
        "settling live work timer into WorkDuration must reuse DisplayKey without splicing"
    );
}

#[test]
fn ended_work_timer_without_duration_clears_work_timer_key() {
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    let timeline = [TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text("hello".into())],
        json!({}),
    ))];
    let mut input = read(&timeline, &activities);
    input.sources = TranscriptRevision::Canonical(1);
    input.work_started_at = Some(std::time::Instant::now());
    p.update_read(input, |_, _| true);
    let old_timer_key = p.rows.last().unwrap().key;

    let mut aborted = read(&timeline, &activities);
    aborted.sources = TranscriptRevision::Canonical(2);
    aborted.work_started_at = None;
    p.update_read(aborted, |_, _| true);
    assert!(p.work_timer_key.is_none());

    let later_timeline = [
        timeline[0].clone(),
        TimelineItem::WorkDuration(std::time::Duration::from_secs(1)),
    ];
    let mut later = read(&later_timeline, &activities);
    later.sources = TranscriptRevision::Canonical(3);
    later.work_started_at = None;
    p.update_read(later, |_, _| true);
    assert_ne!(
        p.rows.last().unwrap().key,
        old_timer_key,
        "a later unrelated turn must not inherit a cleared work timer key"
    );
}
