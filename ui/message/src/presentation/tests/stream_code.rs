//! Absolute source snapshots must not promote authored Markdown into operations.
use octarium_domain::session::{
    projection::StreamingMessage,
    provenance::{BlockIdentity, CompletionHandoff, StreamEpoch},
};
use octarium_ui_text::native::ReadingKind;

use super::*;
use crate::{
    groups::ActivityGroups,
    input::LiveMessage,
    locale::SessionLocale,
    rows::{self, ActivityVisual, RowPresentation, SectionPresentation},
};

fn assert_markdown(p: &Presentation, expected: &str, code: &str) {
    assert_eq!(
        p.rows.len(),
        1,
        "no code card or extra operation: {expected}"
    );
    assert!(
        matches!(
            &p.rows[0].body,
            DisplayBody::Prose { role: MessageRole::Assistant, blocks }
                if blocks.len() == 1 && blocks[0].text.as_deref() == Some(expected)
        ),
        "ordinary fence must remain original assistant prose: {:?}",
        p.rows
    );
    assert_eq!(p.rows[0].sources.len(), 1);
    assert_eq!(p.rows[0].sources[0].block_index, 4);
    let mut groups = ActivityGroups::default();
    groups.rebuild(&p.rows, |_| false);
    assert_eq!(groups.headers.len(), 0, "body prose is never work");
    let native = rows::project(42, &groups, &SessionLocale::new(Default::default()), None);
    let row = &native[0];
    assert_eq!(row.presentation, RowPresentation::Assistant);
    assert_eq!(row.activity_visual, ActivityVisual::Other);
    assert!(!row.group && !row.disclosure && !row.expandable);
    assert!(row.status.is_empty() && row.activity_state.is_none());
    assert_eq!(row.sections.len(), 1);
    let section = &row.sections[0];
    assert_eq!(section.presentation, SectionPresentation::Body);
    assert_eq!(section.kind, ReadingKind::Markdown);
    assert!(section.label.is_empty(), "no Input heading");
    assert_eq!(section.text.as_ref(), expected, "exact ordered Source Copy");
    let prepared = octarium_ui_text::markdown::prepare(section.text.clone().into());
    assert_eq!(prepared.source().as_ref(), expected);
    let codes = prepared
        .document()
        .blocks
        .iter()
        .filter_map(|block| match block {
            nsh_base::text_view::Block::CodeBlock(block) => Some(block),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(codes.len(), 1, "normal Markdown code block");
    assert_eq!(codes[0].language.as_deref(), Some("rust"));
    assert_eq!(codes[0].code, code);
}

#[test]
fn cumulative_stream_fences_remain_markdown_through_canonical_history() {
    let activities = BTreeMap::new();
    for observed in [false, true] {
        for fence in ["```", "````", "~~~"] {
            let epoch = StreamEpoch {
                epoch: 11,
                generation: Some(1),
                producer_message_id: Some("reply".into()),
                role: MessageRole::Assistant,
                tool_call_id: None,
                tool_name: None,
                is_error: false,
            };
            let mut p = Presentation::default();
            let mut text = String::new();
            let mut keys = None;
            for (revision, (delta, code)) in [
                (
                    format!("说明 [参考][ref]\n\n{fence}rust\nlet a = 1;\n"),
                    "let a = 1;",
                ),
                (
                    "let b = \"中文\";\n".into(),
                    "let a = 1;\nlet b = \"中文\";",
                ),
                (format!("{fence}\n"), "let a = 1;\nlet b = \"中文\";"),
                (
                    "\n后续正文\n\n[ref]: https://example.test\n".into(),
                    "let a = 1;\nlet b = \"中文\";",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                text.push_str(&delta);
                let stream = StreamingMessage {
                    blocks: BTreeMap::from([(4, ContentBlock::Text(text.clone()))]).into(),
                    ..Default::default()
                };
                let live = [LiveMessage::new(
                    "reply:block4",
                    NormalizedMessage::new(
                        MessageRole::Assistant,
                        vec![ContentBlock::Text(text.clone())],
                        json!({}),
                    ),
                )
                .with_block_offset(Some(4))
                .with_streaming(true)];
                let mut input = read(&[], &activities);
                input.phase = &ConversationPhase::Streaming;
                input.stream = TranscriptRevision::Canonical(revision as u64 + 1);
                if observed {
                    input = input.with_live_messages(&live);
                } else {
                    input.streaming = Some(&stream);
                    input.active = Some(&epoch);
                }
                assert!(p.update_read(input, |_, _| true));
                assert_markdown(&p, &text, code);
                let current = (p.rows[0].key, p.rows[0].sources[0].key);
                assert_eq!(*keys.get_or_insert(current), current);
                assert!(!p.update_read(input, |_, _| true));
            }
            let mut blocks = vec![ContentBlock::Thinking(String::new()); 4];
            blocks.push(ContentBlock::Text(text.clone()));
            let mut committed = NormalizedMessage::new(MessageRole::Assistant, blocks, json!({}));
            committed.source_entry_id = Some("record".into());
            committed.producer_message_id = Some("reply".into());
            let timeline = [TimelineItem::HistoryMessage(committed)];
            let handoffs = [CompletionHandoff {
                stream: epoch,
                timeline_index: 0,
                blocks: BTreeMap::from([(4, BlockIdentity::Text)]),
            }];
            let receipt = [LiveMessage::new(
                "reply:block4",
                NormalizedMessage::new(
                    MessageRole::Assistant,
                    vec![ContentBlock::Text(text.clone())],
                    json!({}),
                ),
            )
            .with_block_offset(Some(4))
            .with_canonical_id(Some("record".into()))];
            let mut input = read(&timeline, &activities);
            input.sources = TranscriptRevision::Canonical(1);
            input.stream = TranscriptRevision::Canonical(5);
            if observed {
                input = input.with_live_messages(&receipt);
            } else {
                input.completed = &handoffs;
            }
            p.update_read(input, |_, _| true);
            assert_markdown(&p, &text, "let a = 1;\nlet b = \"中文\";");
            assert_eq!(Some((p.rows[0].key, p.rows[0].sources[0].key)), keys);
            assert_eq!(p.rows[0].sources[0].timeline_index, Some(0));
            let mut fresh = Presentation::default();
            fresh.update_read(read(&timeline, &activities), |_, _| true);
            assert_markdown(&fresh, &text, "let a = 1;\nlet b = \"中文\";");
        }
    }
}

#[test]
fn neighboring_invocation_evidence_promotes_only_the_corresponding_code() {
    use octarium_domain::session::tool::ToolPresentation;

    use crate::presentation::SectionKind;

    let activities = BTreeMap::new();
    let text = "Example:\n\n```js\nexample();\n```\n\nExecuting:\n\n```js\nactual();\n```\n\nAfter";
    for observed in [false, true] {
        let mut p = Presentation::default();
        for (revision, evidence) in [None, Some("actual();"), None].into_iter().enumerate() {
            let mut facts = ToolPresentation::default();
            facts.execution_sources = evidence.into_iter().map(str::to_owned).collect();
            let blocks = vec![
                ContentBlock::Text(text.into()),
                ContentBlock::ToolCall {
                    id: "invoke".into(),
                    name: "native".into(),
                    arguments: json!({"code":"actual();"}).into(),
                    argument_buffer: String::new(),
                },
            ];
            let mut message =
                NormalizedMessage::new(MessageRole::Assistant, blocks.clone(), json!({}));
            message
                .tool_presentations
                .insert("invoke".into(), facts.clone());
            let live = [LiveMessage::new("producer", message).with_streaming(true)];
            let stream = StreamingMessage {
                blocks: blocks.into_iter().enumerate().collect(),
                tool_presentations: BTreeMap::from([("invoke".into(), facts)]),
                ..Default::default()
            };
            let mut input = read(&[], &activities);
            input.phase = &ConversationPhase::Streaming;
            input.stream = TranscriptRevision::Canonical(revision as u64 + 1);
            if observed {
                input = input.with_live_messages(&live);
            } else {
                input.streaming = Some(&stream);
            }
            p.update_read(input, |_, _| true);
            let code = p
                .rows
                .iter()
                .filter_map(|row| match &row.body {
                    DisplayBody::Information(info)
                        if info.kind == InformationKind::ExecutionCode =>
                    {
                        Some(info)
                    }
                    DisplayBody::Information(info) => {
                        assert_eq!(
                            info.kind,
                            InformationKind::Tool,
                            "real invocation remains a tool"
                        );
                        None
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(code.len(), usize::from(evidence.is_some()));
            if let Some(info) = code.first() {
                assert_eq!(info.sections[0].kind, SectionKind::Input);
                assert_eq!(
                    info.sections[0].contents[0].text.as_ref(),
                    "```js\nactual();\n```\n\n"
                );
            }
            let mut groups = ActivityGroups::default();
            groups.rebuild(&p.rows, |_| false);
            assert_eq!(
                groups
                    .headers
                    .values()
                    .map(|g| g.children.len())
                    .sum::<usize>(),
                p.rows
                    .iter()
                    .filter(|row| matches!(row.body, DisplayBody::Information(_)))
                    .count()
            );
            assert!(
                p.rows
                    .iter()
                    .any(|row| matches!(&row.body, DisplayBody::Prose { blocks, .. }
                if blocks[0].text.as_ref().is_some_and(|source| source.contains("example();"))))
            );
        }
    }
}

#[test]
fn real_namespaced_workflow_fence_is_inside_its_call_not_a_second_operation() {
    let source = "```js workflow\nawait run('你好');\n```\n";
    let raw = json!({"role":"assistant", "content":[
        {"type":"text", "text":source},
        {"type":"toolCall", "id":"flow", "name":"functions.subagent", "arguments":{"workflow":true}}
    ]});
    for live in [false, true] {
        let message = octarium_pi::protocol::normalize_message(raw.clone());
        let timeline = [TimelineItem::Message(message.clone())];
        let messages = [LiveMessage::new("workflow", message).with_streaming(true)];
        let activities = BTreeMap::new();
        let mut p = Presentation::default();
        let mut input = read(if live { &[] } else { &timeline }, &activities);
        if live {
            input = input.with_live_messages(&messages);
        }
        p.update_read(input, |_, _| true);
        assert_eq!(
            p.rows.len(),
            1,
            "one actual workflow operation, not code + tool: {live}"
        );
        let DisplayBody::Information(info) = &p.rows[0].body else {
            panic!("tool")
        };
        assert_eq!(info.kind, InformationKind::Tool);
        assert!(
            info.sections
                .iter()
                .any(|s| s.contents.iter().any(|c| c.text.as_ref() == source))
        );
        let mut groups = ActivityGroups::default();
        groups.rebuild(&p.rows, |_| false);
        assert_eq!(
            groups
                .headers
                .values()
                .map(|g| g.children.len())
                .sum::<usize>(),
            1
        );
        let projected = rows::project(42, &groups, &SessionLocale::new(Default::default()), None);
        let call = &projected[0].children[0];
        let code = call
            .sections
            .iter()
            .find(|s| s.text.as_ref() == source)
            .unwrap();
        assert_eq!(code.kind, ReadingKind::Code(Some("js".into())));
        assert_eq!(code.formatted.as_deref(), Some("await run('你好');"));
        // An unchanged block topology must still invalidate this association
        // when authoritative adapter designation is withdrawn.
        let mut revoked = octarium_pi::protocol::normalize_message(raw.clone());
        revoked.execution_ranges.clear();
        for facts in revoked.tool_presentations.values_mut() {
            facts.execution_sources.clear();
        }
        let timeline = [TimelineItem::Message(revoked.clone())];
        let messages = [LiveMessage::new("workflow", revoked).with_streaming(true)];
        let mut input = read(if live { &[] } else { &timeline }, &activities);
        input.sources = TranscriptRevision::Canonical(2);
        input.stream = TranscriptRevision::Canonical(2);
        if live {
            input = input.with_live_messages(&messages);
        }
        p.update_read(input, |_, _| true);
        assert!(
            p.rows
                .iter()
                .any(|r| matches!(&r.body, DisplayBody::Prose { blocks, .. }
            if blocks.iter().any(|b| b.text.as_deref() == Some(source))))
        );
        assert!(
            !p.rows
                .iter()
                .any(|r| matches!(&r.body, DisplayBody::Information(info)
            if info.sections.iter().any(|s| s.contents.iter().any(|c| c.text.as_ref() == source))))
        );
    }
}

#[test]
fn explicit_live_execution_range_remains_a_designated_input_without_a_tool() {
    use crate::presentation::SectionKind;

    let text = "```js\nactual();\n```";
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        json!({}),
    );
    message
        .execution_ranges
        .insert(0, std::iter::once(0..text.len()).collect());
    let messages = [LiveMessage::new("designated", message).with_streaming(true)];
    let activities = BTreeMap::new();
    let mut p = Presentation::default();
    p.update_read(
        read(&[], &activities).with_live_messages(&messages),
        |_, _| true,
    );
    assert_eq!(p.rows.len(), 1);
    let DisplayBody::Information(info) = &p.rows[0].body else {
        panic!("designated execution")
    };
    assert_eq!(info.kind, InformationKind::ExecutionCode);
    assert_eq!(info.sections[0].kind, SectionKind::Input);
    assert_eq!(info.sections[0].contents[0].text.as_ref(), text);
}

#[test]
fn actual_bash_activity_and_result_keep_tool_input_output_and_running_state() {
    use octarium_domain::{
        ActivityKind, ActivityState,
        session::tool::{ToolCategory, ToolPresentation},
    };

    use crate::presentation::SectionKind;

    let text = "说明\n\n```sh\nprintf example\n```";
    let mut facts = ToolPresentation::default();
    facts.category = ToolCategory::Execute;
    facts.command = Some("printf actual".into());
    let mut call = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![
            ContentBlock::Text(text.into()),
            ContentBlock::ToolCall {
                id: "bash-1".into(),
                name: "bash".into(),
                arguments: json!({"command":"printf actual"}).into(),
                argument_buffer: String::new(),
            },
        ],
        json!({}),
    );
    call.tool_presentations
        .insert("bash-1".into(), facts.clone());
    let mut timeline = vec![TimelineItem::Message(call)];
    let mut activity = ActivityItem::new(
        "bash-1".into(),
        "bash".into(),
        ActivityKind::Bash,
        ActivityState::Running,
        None,
    );
    activity.output = Some(vec![ContentBlock::Text("partial".into())]);
    let activities = BTreeMap::from([("bash-1".into(), activity)]);
    let mut p = Presentation::default();
    for settled in [false, true] {
        if settled {
            let mut result = NormalizedMessage::new(
                MessageRole::ToolResult,
                vec![ContentBlock::Text("actual output".into())],
                json!({}),
            );
            result.tool_call_id = Some("bash-1".into());
            result.tool_name = Some("bash".into());
            result.state = Some(ActivityState::Succeeded);
            result.result_presentation = Some(facts.clone());
            timeline.push(TimelineItem::Message(result));
        }
        let mut input = read(&timeline, &activities);
        input.phase = &ConversationPhase::Streaming;
        input.sources = TranscriptRevision::Canonical(u64::from(settled));
        p.update_read(input, |_, _| true);
        assert_eq!(
            p.rows
                .iter()
                .filter(|row| !matches!(row.body, DisplayBody::Placeholder))
                .count(),
            2,
            "one Markdown prose plus the actual paired tool"
        );
        assert!(
            matches!(&p.rows[0].body, DisplayBody::Prose { blocks, .. } if blocks[0].text.as_deref() == Some(text))
        );
        let DisplayBody::Information(info) = &p.rows[1].body else {
            panic!("Bash tool")
        };
        assert_eq!(info.kind, InformationKind::Terminal);
        assert_eq!(
            info.state,
            Some(if settled {
                ActivityState::Succeeded
            } else {
                ActivityState::Running
            })
        );
        assert!(info.sections.iter().any(|s| {
            s.kind == SectionKind::Input
                && s.contents
                    .iter()
                    .any(|c| c.text.as_ref() == "printf actual")
        }));
        assert!(info.sections.iter().any(|s| {
            s.kind == SectionKind::Output
                && s.contents
                    .iter()
                    .any(|c| c.text.as_ref() == if settled { "actual output" } else { "partial" })
        }));
        let mut groups = ActivityGroups::default();
        groups.rebuild(&p.rows, |_| false);
        assert_eq!(groups.headers.len(), 1);
        assert_eq!(groups.headers.values().next().unwrap().children.len(), 1);
        assert_eq!(
            groups
                .headers
                .values()
                .next()
                .unwrap()
                .operations_label(&SessionLocale::new(Default::default())),
            "1 operation"
        );
    }
}
