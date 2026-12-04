//! Tagged reasoning is display-only; original blocks and stream indexes stay intact.
use super::*;
use crate::{
    domain::session::{
        projection::StreamingMessage,
        provenance::{BlockIdentity, CompletionHandoff, StreamEpoch},
    },
    input::LiveMessage,
};

fn epoch() -> StreamEpoch {
    StreamEpoch {
        epoch: 7,
        generation: Some(1),
        producer_message_id: None,
        role: MessageRole::Assistant,
        tool_call_id: None,
        tool_name: None,
        is_error: false,
    }
}

fn bodies(presentation: &Presentation) -> Vec<(&'static str, String)> {
    presentation
        .rows
        .iter()
        .filter_map(|row| match &row.body {
            DisplayBody::Prose { blocks, .. } => Some((
                "prose",
                blocks
                    .iter()
                    .filter_map(|block| block.text.as_deref())
                    .collect(),
            )),
            DisplayBody::Information(info) if info.kind == InformationKind::Thinking => {
                assert!(info.expandable);
                Some((
                    "thinking",
                    info.sections
                        .iter()
                        .flat_map(|section| &section.contents)
                        .map(|content| content.text.as_ref())
                        .collect(),
                ))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn tagged_thinking_in_assistant_text_is_not_prose() {
    let text = "<thinking>**Hiding the task prompt in UI**\n\nI’m considering a pure UI projection.\n</thinking>";
    let message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        json!({"content":text}),
    );
    let timeline = [TimelineItem::Message(message.clone())];
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        bodies(&p),
        vec![(
            "thinking",
            "**Hiding the task prompt in UI**\n\nI’m considering a pure UI projection.\n".into()
        )]
    );
    assert_eq!(message.blocks, vec![ContentBlock::Text(text.into())]);
    assert_eq!(message.raw, json!({"content":text}));
}

#[test]
fn fragmented_tagged_thinking_never_leaks_into_stream_prose() {
    let activities = BTreeMap::new();
    let epoch = epoch();
    let mut stream = StreamingMessage::default();
    let mut p = Presentation::default();
    let mut text = String::new();
    for (sequence, (delta, expected)) in [
        ("<thi", vec![]),
        ("nking>计划", vec![("thinking", "计划")]),
        ("\n\t详情</thin", vec![("thinking", "计划\n\t详情")]),
        (
            "king>正文",
            vec![("thinking", "计划\n\t详情"), ("prose", "正文")],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        text.push_str(delta);
        stream.blocks.insert(4, ContentBlock::Text(text.clone()));
        let mut input = read(&[], &activities);
        input.streaming = Some(&stream);
        input.phase = &ConversationPhase::Streaming;
        input.active = Some(&epoch);
        input.stream = TranscriptRevision::Canonical(sequence as u64);
        p.update_read(input, |_, _| true);
        assert_eq!(
            bodies(&p),
            expected
                .into_iter()
                .map(|(kind, text)| (kind, text.into()))
                .collect::<Vec<_>>(),
            "fragment {sequence}"
        );
        assert!(
            p.rows
                .iter()
                .flat_map(|row| &row.sources)
                .all(|source| source.block_index == 4)
        );
    }
}

#[test]
fn thinking_and_prose_keep_order_distinct_keys_and_original_copy_bytes() {
    let text = "before<thinking>  **one**\n\t详情  </thinking>middle<think>two</think>after";
    let timeline = [TimelineItem::HistoryMessage(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        json!({}),
    ))];
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        bodies(&p),
        vec![
            ("prose", "before".into()),
            ("thinking", "  **one**\n\t详情  ".into()),
            ("prose", "middle".into()),
            ("thinking", "two".into()),
            ("prose", "after".into())
        ]
    );
    assert_eq!(
        p.rows
            .iter()
            .map(|row| row.key)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        5
    );
    assert_eq!(
        p.rows
            .iter()
            .map(|row| row.sources[0].key)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        5
    );
    assert!(
        p.rows
            .iter()
            .all(|row| row.sources[0].timeline_index == Some(0) && row.sources[0].block_index == 0)
    );
    assert!(!p.update_read(read(&timeline, &activities), |_, _| true));
}

#[test]
fn literal_tags_in_code_escapes_and_non_assistant_roles_are_not_reasoning() {
    let activities = BTreeMap::new();
    for text in [
        "`<thinking>literal</thinking>`",
        "````xml\n<thinking>literal</thinking>\n````\n",
        "~~~xml\n<thinking>literal</thinking>\n~~~\n",
        "    <thinking>literal</thinking>\n",
        "\\<thinking>literal\\</thinking>",
        "<thinkingish>literal</thinkingish>",
        "literal <thi",
        "{\"example\":\"<thinking>literal</thinking>\"}",
    ] {
        let timeline = [TimelineItem::Message(NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(text.into())],
            json!({}),
        ))];
        let mut p = Presentation::default();
        p.update_read(read(&timeline, &activities), |_, _| true);
        assert_eq!(bodies(&p), vec![("prose", text.into())]);
    }
    for role in [
        MessageRole::User,
        MessageRole::ToolResult,
        MessageRole::Custom("test".into()),
    ] {
        let timeline = [TimelineItem::Message(NormalizedMessage::new(
            role,
            vec![ContentBlock::Text("<thinking>literal</thinking>".into())],
            json!({}),
        ))];
        let mut p = Presentation::default();
        p.update_read(read(&timeline, &activities), |_, _| true);
        assert!(!bodies(&p).iter().any(|(kind, _)| *kind == "thinking"));
    }
    let timeline = [TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Thinking(
            "<thinking>already typed</thinking>".into(),
        )],
        json!({}),
    ))];
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        bodies(&p),
        vec![("thinking", "<thinking>already typed</thinking>".into())]
    );
}

#[test]
fn every_character_prefix_handles_split_tags_and_does_not_revisit_history() {
    let activities = BTreeMap::new();
    let timeline = [TimelineItem::Message(NormalizedMessage::new(
        MessageRole::User,
        vec![ContentBlock::Text("question".into())],
        json!({}),
    ))];
    let epoch = epoch();
    let mut stream = StreamingMessage::default();
    let mut p = Presentation::default();
    let text = "<thinking>计划</thinking>答复<thinking>检查</thinking>结束";
    let mut retained_keys = Vec::new();
    for end in text.char_indices().map(|(ix, ch)| ix + ch.len_utf8()) {
        stream
            .blocks
            .insert(9, ContentBlock::Text(text[..end].into()));
        let mut input = read(&timeline, &activities);
        input.streaming = Some(&stream);
        input.phase = &ConversationPhase::Streaming;
        input.active = Some(&epoch);
        input.stream = TranscriptRevision::Canonical(end as u64);
        p.update_read(input, |_, _| true);
        let current: Vec<_> = p
            .rows
            .iter()
            .filter(|row| {
                row.sources
                    .iter()
                    .any(|source| source.timeline_index.is_none())
            })
            .map(|row| row.key)
            .collect();
        assert!(current.starts_with(&retained_keys), "keys changed at {end}");
        retained_keys = current;
        for (kind, text) in bodies(&p) {
            assert!(
                !text.contains('<') && !text.contains('>'),
                "tag leaked in {kind} at {end}: {text}"
            );
        }
        assert!(!p.update_read(input, |_, _| true));
        assert_eq!(p.committed_visits, 1);
    }
    assert_eq!(
        bodies(&p),
        vec![
            ("prose", "question".into()),
            ("thinking", "计划".into()),
            ("prose", "答复".into()),
            ("thinking", "检查".into()),
            ("prose", "结束".into())
        ]
    );
}

#[test]
fn ambiguous_prefix_is_released_for_literal_text_and_when_stream_stops() {
    let activities = BTreeMap::new();
    let epoch = epoch();
    let mut stream = StreamingMessage::default();
    let mut p = Presentation::default();
    for (sequence, (text, streaming, expected)) in [
        ("value <thi", true, "value "),
        ("value <thing>", true, "value <thing>"),
        ("value <thi", true, "value "),
        ("value <thi", false, "value <thi"),
    ]
    .into_iter()
    .enumerate()
    {
        stream.blocks.insert(0, ContentBlock::Text(text.into()));
        let mut input = read(&[], &activities);
        input.streaming = Some(&stream);
        input.active = Some(&epoch);
        input.phase = if streaming {
            &ConversationPhase::Streaming
        } else {
            &ConversationPhase::Settled
        };
        input.stream = TranscriptRevision::Canonical(sequence as u64);
        p.update_read(input, |_, _| true);
        assert_eq!(bodies(&p), vec![("prose", expected.into())]);
    }
}

#[test]
fn code_inside_tagged_thought_stays_literal_and_execution_does_not_hide_reasoning() {
    let text = "<thinking>plan\n\n```xml\n</thinking>\n```\n</thinking>answer";
    let activities = BTreeMap::new();
    let timeline = [TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        json!({}),
    ))];
    let mut p = Presentation::default();
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert_eq!(
        bodies(&p),
        vec![
            ("thinking", "plan\n\n```xml\n</thinking>\n```\n".into()),
            ("prose", "answer".into())
        ]
    );
}

#[test]
fn workflow_offsets_are_translated_after_a_tagged_thought() {
    let script = "```js workflow\nrun();\n```\n";
    let text = format!("<thinking>plan</thinking>\n{script}");
    let activities = BTreeMap::new();
    let mut timeline = [TimelineItem::Message(NormalizedMessage::new(
        MessageRole::Assistant,
        vec![
            ContentBlock::Text(text.clone()),
            ContentBlock::ToolCall {
                id: "workflow".into(),
                name: "subagent".into(),
                arguments: json!({"workflow":true}).into(),
                argument_buffer: String::new(),
            },
        ],
        json!({}),
    ))];
    let mut p = Presentation::default();
    let TimelineItem::Message(message) = &mut timeline[0] else {
        unreachable!()
    };
    let start = text.find(script).unwrap();
    message
        .execution_ranges
        .insert(0, std::iter::once(start..start + script.len()).collect());
    p.update_read(read(&timeline, &activities), |_, _| true);
    assert!(
        matches!(&p.rows[0].body, DisplayBody::Information(info) if info.kind == InformationKind::Thinking)
    );
    let info = p
        .rows
        .iter()
        .find_map(|row| match &row.body {
            DisplayBody::Information(info) if info.kind == InformationKind::ExecutionCode => {
                Some(info)
            }
            _ => None,
        })
        .expect("workflow remains code");
    assert_eq!(info.sections[0].contents[0].text.as_ref(), script);
}

#[test]
fn native_completion_and_observed_history_keep_each_derived_disclosure() {
    let activities = BTreeMap::new();
    let text = "before<thinking>plan</thinking>after";
    let mut blocks = vec![ContentBlock::Thinking(String::new()); 4];
    blocks.push(ContentBlock::Text(text.into()));
    let mut committed = NormalizedMessage::new(MessageRole::Assistant, blocks, json!({}));
    let epoch = epoch();
    let stream = StreamingMessage {
        blocks: BTreeMap::from([(4, ContentBlock::Text(text.into()))]).into(),
        ..Default::default()
    };
    let mut p = Presentation::default();
    let mut input = read(&[], &activities);
    input.streaming = Some(&stream);
    input.phase = &ConversationPhase::Streaming;
    input.active = Some(&epoch);
    input.stream = TranscriptRevision::Canonical(1);
    p.update_read(input, |_, _| true);
    let keys: Vec<_> = p.rows.iter().map(|row| row.key).collect();
    let handoffs = [CompletionHandoff {
        stream: epoch,
        timeline_index: 0,
        blocks: BTreeMap::from([(4, BlockIdentity::Text)]),
    }];
    let timeline = [TimelineItem::Message(committed.clone())];
    let mut input = read(&timeline, &activities);
    input.sources = TranscriptRevision::Canonical(1);
    input.completed = &handoffs;
    p.update_read(input, |_, _| true);
    assert_eq!(p.rows.iter().map(|row| row.key).collect::<Vec<_>>(), keys);
    assert!(
        p.rows
            .iter()
            .all(|row| row.sources[0].timeline_index == Some(0))
    );

    let mut p = Presentation::default();
    let mut live = LiveMessage::new(
        "producer:block4",
        NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(text.into())],
            json!({}),
        ),
    )
    .with_block_offset(Some(4))
    .with_streaming(true);
    let messages = [live.clone()];
    p.update_read(
        read(&[], &activities).with_live_messages(&messages),
        |_, _| true,
    );
    let keys: Vec<_> = p.rows.iter().map(|row| row.key).collect();
    live = live.with_canonical_id(Some("record".into()));
    committed.source_entry_id = Some("record".into());
    let timeline = [TimelineItem::HistoryMessage(committed)];
    let messages = [live];
    let mut input = read(&timeline, &activities).with_live_messages(&messages);
    input.sources = TranscriptRevision::Canonical(1);
    input.stream = TranscriptRevision::Canonical(2);
    p.update_read(input, |_, _| true);
    assert_eq!(p.rows.iter().map(|row| row.key).collect::<Vec<_>>(), keys);
}

#[test]
fn empty_and_unclosed_thoughts_preserve_following_text_without_empty_controls() {
    let activities = BTreeMap::new();
    for (text, expected) in [
        (
            "<thinking> \n\t</thinking>answer",
            vec![("prose", "answer")],
        ),
        ("<thinking>unfinished", vec![("thinking", "unfinished")]),
        (
            "<thinking>unfinished</thi",
            vec![("thinking", "unfinished</thi")],
        ),
        ("<thinking></thinking>", vec![]),
    ] {
        let timeline = [TimelineItem::HistoryMessage(NormalizedMessage::new(
            MessageRole::Assistant,
            vec![ContentBlock::Text(text.into())],
            json!({}),
        ))];
        let mut p = Presentation::default();
        p.update_read(read(&timeline, &activities), |_, _| true);
        assert_eq!(
            bodies(&p),
            expected
                .into_iter()
                .map(|(kind, text)| (kind, text.into()))
                .collect::<Vec<_>>()
        );
    }
}
