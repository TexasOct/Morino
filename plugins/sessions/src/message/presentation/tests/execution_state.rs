//! Derived code views must retain explicit source state through cache updates.
use morino_domain::{
    ActivityState,
    session::{projection::StreamingMessage, provenance::StreamEpoch},
};

use super::*;

fn state(presentation: &Presentation, kind: InformationKind) -> Option<ActivityState> {
    let rows: Vec<_> = presentation
        .rows
        .iter()
        .filter_map(|row| match &row.body {
            DisplayBody::Information(info) if info.kind == kind => Some(info),
            _ => None,
        })
        .collect();
    assert_eq!(rows.len(), 1);
    rows[0].state
}

#[test]
fn ordinary_stream_fence_never_becomes_activity_when_source_state_changes() {
    let activities = BTreeMap::new();
    let epoch = StreamEpoch {
        epoch: 1,
        generation: Some(1),
        producer_message_id: None,
        role: MessageRole::Assistant,
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    };
    let mut stream = StreamingMessage::default();
    stream
        .blocks
        .insert(0, ContentBlock::Text("```sh\nprintf fixture\n```".into()));
    let mut presentation = Presentation::default();
    let mut keys = None;
    for (revision, supplied) in [
        None,
        Some(ActivityState::Running),
        Some(ActivityState::Cancelled),
        None,
    ]
    .into_iter()
    .enumerate()
    {
        stream.state = supplied;
        let mut input = read(&[], &activities);
        input.streaming = Some(&stream);
        input.phase = &ConversationPhase::Streaming;
        input.active = Some(&epoch);
        input.stream = TranscriptRevision::Canonical(revision as u64);
        presentation.update_read(input, |_, _| true);
        assert_eq!(presentation.rows.len(), 1);
        assert!(matches!(
            &presentation.rows[0].body,
            DisplayBody::Prose { role: MessageRole::Assistant, blocks }
                if blocks[0].text.as_deref() == Some("```sh\nprintf fixture\n```")
        ));
        let current: Vec<_> = presentation
            .rows
            .iter()
            .map(|row| (row.key, row.sources[0].key))
            .collect();
        if let Some(previous) = &keys {
            assert_eq!(&current, previous);
        } else {
            keys = Some(current);
        }
    }
}

#[test]
fn designated_committed_execution_uses_source_state_instead_of_completion_guess() {
    let activities = BTreeMap::new();
    let text = "```sh\nprintf fixture\n```";
    for supplied in [
        None,
        Some(ActivityState::Running),
        Some(ActivityState::Cancelled),
        Some(ActivityState::Succeeded),
    ] {
        let mut message = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(text.into())],
            json!({}),
        );
        message.state = supplied;
        message
            .execution_ranges
            .insert(0, std::iter::once(0..text.len()).collect());
        let timeline = [TimelineItem::HistoryMessage(message)];
        let mut presentation = Presentation::default();
        presentation.update_read(read(&timeline, &activities), |_, _| true);
        assert_eq!(
            state(&presentation, InformationKind::ExecutionCode),
            supplied
        );
    }
}
