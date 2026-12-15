use serde_json::Value;

use super::{
    StreamingMessage,
    stream_blocks::{StreamingBlock, StreamingText},
};
use crate::session::message::{ContentBlock, MessageDelta};

impl StreamingMessage {
    /// Apply one adapter-normalized delta to this sparse streaming draft.
    ///
    /// This is a pure in-memory block merge: it does not read events, clocks,
    /// facades or the filesystem, and it never commits a message. Batch
    /// children are applied recursively in source order. Unsequenced token
    /// chunks are not deduplicated and no sequence or envelope offset is
    /// inspected; the caller owns envelope scope and sequence.
    ///
    /// A missing [`MessageDelta::Unknown`] slot appends after the current
    /// highest slot, starting at 1. This returns the raw evidence for unknown
    /// deltas that have no representable sparse slot because the highest slot
    /// is `usize::MAX`; the caller retains that evidence outside the draft.
    pub fn apply_delta(&mut self, delta: MessageDelta) -> Vec<Value> {
        match delta {
            MessageDelta::Batch(deltas) => {
                let mut unplaced = Vec::new();
                for delta in deltas {
                    unplaced.extend(self.apply_delta(delta));
                }
                unplaced
            }
            MessageDelta::ToolPresentations(presentations) => {
                self.tool_presentations.extend(presentations);
                Vec::new()
            }
            MessageDelta::Text { index, delta } => {
                self.append_text(index, &delta, false);
                Vec::new()
            }
            MessageDelta::Thinking { index, delta } => {
                self.append_text(index, &delta, true);
                Vec::new()
            }
            MessageDelta::TextEnd { index, content } => {
                self.blocks.insert(index, ContentBlock::Text(content));
                Vec::new()
            }
            MessageDelta::ThinkingEnd { index, content } => {
                self.blocks.insert(index, ContentBlock::Thinking(content));
                Vec::new()
            }
            MessageDelta::ToolStart { index, id, name } => {
                self.blocks.insert(
                    index,
                    ContentBlock::ToolCall {
                        id,
                        name,
                        arguments: Value::Object(Default::default()).into(),
                        argument_buffer: String::new(),
                    },
                );
                Vec::new()
            }
            MessageDelta::ToolArguments { index, delta } => {
                if let Some(StreamingBlock::ToolCall {
                    argument_buffer, ..
                }) = self.blocks.edit_if(index, |block| {
                    !delta.is_empty() && matches!(block, StreamingBlock::ToolCall { .. })
                }) {
                    argument_buffer.push_str(&delta);
                }
                Vec::new()
            }
            MessageDelta::ToolEnd { index, block } => {
                self.blocks.insert(index, block);
                Vec::new()
            }
            MessageDelta::Unknown { index, raw } => {
                let index = index.or_else(|| {
                    self.blocks
                        .keys()
                        .next_back()
                        .copied()
                        .unwrap_or_default()
                        .checked_add(1)
                });
                if let Some(index) = index {
                    self.blocks.insert(index, ContentBlock::Unknown(raw.into()));
                    Vec::new()
                } else {
                    vec![raw]
                }
            }
        }
    }

    fn append_text(&mut self, index: usize, delta: &str, thinking: bool) {
        if let Some(StreamingBlock::Text(text) | StreamingBlock::Thinking(text)) =
            self.blocks.edit_if(index, |block| {
                !delta.is_empty()
                    && matches!(block, StreamingBlock::Text(_) | StreamingBlock::Thinking(_))
            })
        {
            text.push_str(delta);
        } else if !self.blocks.contains_key(&index) {
            let text = StreamingText::from(delta);
            let block = if thinking {
                StreamingBlock::Thinking(text)
            } else {
                StreamingBlock::Text(text)
            };
            self.blocks.insert_streaming(index, block);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use crate::session::{
        conversation::TimelineItem,
        event::SessionEvent,
        message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
        projection::{ConversationState, StreamingMessage, stream_blocks::StreamingBlock},
        tool::ToolPresentation,
    };

    fn pair(blocks: Vec<ContentBlock>) -> (StreamingMessage, ConversationState) {
        let mut state = ConversationState::default();
        state.apply(SessionEvent::MessageStart {
            message: NormalizedMessage::new(MessageRole::Assistant, blocks, json!({})),
        });
        let draft = state
            .streaming
            .clone()
            .expect("MessageStart creates a streaming draft");
        (draft, state)
    }

    fn apply_both(
        draft: &mut StreamingMessage,
        state: &mut ConversationState,
        delta: MessageDelta,
    ) {
        let timeline_start = state.timeline.len();
        let unplaced = draft.apply_delta(delta.clone());
        state.apply(SessionEvent::MessageUpdate { delta });
        let streamed = state
            .streaming
            .as_ref()
            .expect("MessageUpdate creates a streaming draft");
        assert_eq!(draft.blocks, streamed.blocks);
        assert_eq!(draft.tool_presentations, streamed.tool_presentations);
        let retained = state.timeline[timeline_start..]
            .iter()
            .filter_map(|item| match item {
                TimelineItem::Unknown(item) => Some(item.raw.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(unplaced, retained);
    }

    fn tool_call(id: &str, name: &str) -> ContentBlock {
        ContentBlock::ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: json!({}).into(),
            argument_buffer: String::new(),
        }
    }

    #[test]
    fn text_and_thinking_append_utf8_and_repeat_identical_tokens() {
        let (mut draft, mut state) = pair(Vec::new());
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Text {
                index: 0,
                delta: "你".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Thinking {
                index: 1,
                delta: "思".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Text {
                index: 0,
                delta: "好🙂".into(),
            },
        );
        // Unsequenced identical chunks are appended again, not deduplicated.
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Text {
                index: 0,
                delta: "你".into(),
            },
        );
        assert_eq!(
            draft.blocks.get(&0),
            Some(&StreamingBlock::Text("你好🙂你".into()))
        );
        assert_eq!(
            draft.blocks.get(&1),
            Some(&StreamingBlock::Thinking("思".into()))
        );
    }

    #[test]
    fn text_and_thinking_accept_either_existing_text_like_variant() {
        let (mut draft, mut state) = pair(Vec::new());
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Thinking {
                index: 2,
                delta: "a".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Text {
                index: 2,
                delta: "b".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Text {
                index: 3,
                delta: "c".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Thinking {
                index: 3,
                delta: "d".into(),
            },
        );
        assert_eq!(
            draft.blocks.get(&2),
            Some(&StreamingBlock::Thinking("ab".into()))
        );
        assert_eq!(
            draft.blocks.get(&3),
            Some(&StreamingBlock::Text("cd".into()))
        );
    }

    #[test]
    fn sparse_high_slots_and_out_of_order_blocks_keep_exact_positions() {
        let (mut draft, mut state) = pair(Vec::new());
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Text {
                index: 7,
                delta: "seven".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Thinking {
                index: 2,
                delta: "two".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Unknown {
                index: None,
                raw: json!({"slot":"after-seven"}),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Text {
                index: 5,
                delta: "five".into(),
            },
        );
        assert_eq!(
            draft.blocks.keys().copied().collect::<Vec<_>>(),
            vec![2, 5, 7, 8]
        );
        assert_eq!(
            draft.blocks.get(&7),
            Some(&StreamingBlock::Text("seven".into()))
        );
        assert_eq!(
            draft.blocks.get(&8),
            Some(&StreamingBlock::Unknown(
                json!({"slot":"after-seven"}).into()
            ))
        );
    }

    #[test]
    fn wrong_block_target_does_not_rewrite_or_create() {
        let seed = tool_call("seed", "read");
        let (mut draft, mut state) = pair(vec![seed.clone()]);
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Text {
                index: 0,
                delta: "ignored".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Thinking {
                index: 0,
                delta: "ignored".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::ToolArguments {
                index: 1,
                delta: "orphan".into(),
            },
        );
        assert_eq!(
            draft.blocks.get(&0).map(StreamingBlock::to_content_block),
            Some(seed)
        );
        assert!(!draft.blocks.contains_key(&1));

        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Text {
                index: 1,
                delta: "text".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::ToolArguments {
                index: 1,
                delta: "noise".into(),
            },
        );
        assert_eq!(
            draft.blocks.get(&1),
            Some(&StreamingBlock::Text("text".into()))
        );
    }

    #[test]
    fn authoritative_ends_replace_assembled_blocks() {
        let (mut draft, mut state) = pair(Vec::new());
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Text {
                index: 0,
                delta: "partial".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::TextEnd {
                index: 0,
                content: "authoritative".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Thinking {
                index: 1,
                delta: "plan".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::ThinkingEnd {
                index: 1,
                content: "final plan".into(),
            },
        );
        assert_eq!(
            draft.blocks.get(&0),
            Some(&StreamingBlock::Text("authoritative".into()))
        );
        assert_eq!(
            draft.blocks.get(&1),
            Some(&StreamingBlock::Thinking("final plan".into()))
        );
    }

    #[test]
    fn tool_arguments_buffer_then_final_tool_end_replaces() {
        let (mut draft, mut state) = pair(Vec::new());
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::ToolStart {
                index: 3,
                id: "call-3".into(),
                name: "bash".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::ToolArguments {
                index: 3,
                delta: "{\"command\":".into(),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::ToolArguments {
                index: 3,
                delta: "\"ls\"}".into(),
            },
        );
        assert_eq!(
            draft.blocks.get(&3),
            Some(&StreamingBlock::ToolCall {
                id: "call-3".into(),
                name: "bash".into(),
                arguments: json!({}).into(),
                argument_buffer: "{\"command\":\"ls\"}".into(),
            })
        );
        let final_block = ContentBlock::ToolCall {
            id: "call-3".into(),
            name: "bash".into(),
            arguments: json!({"command":"ls"}).into(),
            argument_buffer: "{\"command\":\"ls\"}".into(),
        };
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::ToolEnd {
                index: 3,
                block: final_block.clone(),
            },
        );
        assert_eq!(
            draft.blocks.get(&3).map(StreamingBlock::to_content_block),
            Some(final_block)
        );
    }

    #[test]
    fn unknown_slot_creation_and_exhaustion_keep_evidence() {
        let (mut draft, mut state) = pair(Vec::new());
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Unknown {
                index: None,
                raw: json!({"empty":true}),
            },
        );
        assert_eq!(
            draft.blocks.get(&1),
            Some(&StreamingBlock::Unknown(json!({"empty":true}).into()))
        );
        assert!(!draft.blocks.contains_key(&0));

        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Unknown {
                index: Some(usize::MAX),
                raw: json!({"explicit":"max"}),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Unknown {
                index: None,
                raw: json!({"lost":"first"}),
            },
        );
        apply_both(
            &mut draft,
            &mut state,
            MessageDelta::Unknown {
                index: None,
                raw: json!({"lost":"second"}),
            },
        );
        assert_eq!(
            draft.blocks.get(&usize::MAX),
            Some(&StreamingBlock::Unknown(json!({"explicit":"max"}).into()))
        );
        assert_eq!(draft.blocks.len(), 2);
        let retained = state
            .timeline
            .iter()
            .filter_map(|item| match item {
                TimelineItem::Unknown(item) => Some(item.raw.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            retained,
            vec![json!({"lost":"first"}), json!({"lost":"second"})]
        );
    }

    #[test]
    fn every_delta_variant_and_source_order_match_production() {
        let (mut draft, mut state) = pair(Vec::new());
        let presentations = BTreeMap::from([(
            "call-2".to_owned(),
            ToolPresentation {
                preview: "bash".into(),
                ..Default::default()
            },
        )]);
        let batch = MessageDelta::Batch(vec![
            MessageDelta::ToolPresentations(presentations.clone()),
            MessageDelta::Text {
                index: 0,
                delta: "assembled".into(),
            },
            MessageDelta::Thinking {
                index: 1,
                delta: "thought".into(),
            },
            MessageDelta::ToolStart {
                index: 2,
                id: "call-2".into(),
                name: "bash".into(),
            },
            MessageDelta::ToolArguments {
                index: 2,
                delta: "{\"command\":".into(),
            },
            MessageDelta::ToolArguments {
                index: 2,
                delta: "\"ls\"}".into(),
            },
            MessageDelta::ThinkingEnd {
                index: 1,
                content: "final thought".into(),
            },
            MessageDelta::TextEnd {
                index: 0,
                content: "final".into(),
            },
            MessageDelta::ToolEnd {
                index: 2,
                block: ContentBlock::ToolCall {
                    id: "call-2".into(),
                    name: "bash".into(),
                    arguments: json!({"command":"ls"}).into(),
                    argument_buffer: "{\"command\":\"ls\"}".into(),
                },
            },
            MessageDelta::Unknown {
                index: None,
                raw: json!({"opaque":1}),
            },
        ]);
        apply_both(&mut draft, &mut state, batch);
        assert_eq!(draft.tool_presentations, presentations);
        assert_eq!(
            draft.blocks.get(&0),
            Some(&StreamingBlock::Text("final".into()))
        );
        assert_eq!(
            draft.blocks.get(&1),
            Some(&StreamingBlock::Thinking("final thought".into()))
        );
        assert_eq!(
            draft.blocks.get(&2),
            Some(&StreamingBlock::ToolCall {
                id: "call-2".into(),
                name: "bash".into(),
                arguments: json!({"command":"ls"}).into(),
                argument_buffer: "{\"command\":\"ls\"}".into(),
            })
        );
        assert_eq!(
            draft.blocks.get(&3),
            Some(&StreamingBlock::Unknown(json!({"opaque":1}).into()))
        );

        // Batch children are applied in source order; a later replacement wins.
        let ordered = MessageDelta::Batch(vec![
            MessageDelta::TextEnd {
                index: 5,
                content: "later".into(),
            },
            MessageDelta::Text {
                index: 5,
                delta: "append".into(),
            },
        ]);
        apply_both(&mut draft, &mut state, ordered);
        assert_eq!(
            draft.blocks.get(&5),
            Some(&StreamingBlock::Text("laterappend".into()))
        );
    }

    #[test]
    fn batched_and_unbatched_sequences_keep_evidence_order() {
        let deltas = vec![
            MessageDelta::Text {
                index: 0,
                delta: "a".into(),
            },
            MessageDelta::Unknown {
                index: Some(usize::MAX),
                raw: json!({"slot":"max"}),
            },
            MessageDelta::Unknown {
                index: None,
                raw: json!({"lost":1}),
            },
            MessageDelta::Unknown {
                index: None,
                raw: json!({"lost":2}),
            },
            MessageDelta::Text {
                index: 0,
                delta: "b".into(),
            },
        ];

        let (mut batched_draft, mut batched_state) = pair(Vec::new());
        let batched_evidence = batched_draft.apply_delta(MessageDelta::Batch(deltas.clone()));
        batched_state.apply(SessionEvent::MessageUpdate {
            delta: MessageDelta::Batch(deltas.clone()),
        });

        let (mut single_draft, mut single_state) = pair(Vec::new());
        let mut single_evidence = Vec::new();
        for delta in deltas {
            single_evidence.extend(single_draft.apply_delta(delta.clone()));
            single_state.apply(SessionEvent::MessageUpdate { delta });
        }

        assert_eq!(batched_draft.blocks, single_draft.blocks);
        assert_eq!(
            batched_draft.tool_presentations,
            single_draft.tool_presentations
        );
        assert_eq!(batched_evidence, single_evidence);
        assert_eq!(batched_evidence, vec![json!({"lost":1}), json!({"lost":2})]);
        assert_eq!(
            batched_state.streaming.as_ref().unwrap().blocks,
            single_state.streaming.as_ref().unwrap().blocks
        );
        let retained = batched_state
            .timeline
            .iter()
            .filter_map(|item| match item {
                TimelineItem::Unknown(item) => Some(item.raw.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(retained, batched_evidence);
    }

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0 >> 33
        }

        fn pick(&mut self, bound: u64) -> u64 {
            self.next() % bound
        }
    }

    const TOKENS: [&str; 6] = ["a", "é", "中", "🙂", "xy", ""];

    fn random_token(rng: &mut Lcg) -> String {
        TOKENS[rng.pick(TOKENS.len() as u64) as usize].to_owned()
    }

    fn random_content(rng: &mut Lcg) -> String {
        format!("{}{}", random_token(rng), random_token(rng))
    }

    fn slot_index(rng: &mut Lcg) -> usize {
        match rng.pick(10) {
            0 => 40 + rng.pick(8) as usize,
            _ => rng.pick(6) as usize,
        }
    }

    fn random_block(rng: &mut Lcg) -> ContentBlock {
        match rng.pick(3) {
            0 => ContentBlock::Text(random_content(rng)),
            1 => ContentBlock::Unknown(json!({"block":"unknown","value":rng.next()}).into()),
            _ => ContentBlock::ToolCall {
                id: format!("call-{}", rng.pick(4)),
                name: "bash".into(),
                arguments: json!({"command":"ls"}).into(),
                argument_buffer: random_content(rng),
            },
        }
    }

    fn random_delta(rng: &mut Lcg, depth: u8, seen: &mut [usize; 10]) -> MessageDelta {
        let choice = if depth == 0 {
            1 + rng.pick(9) as usize
        } else {
            rng.pick(10) as usize
        };
        seen[choice] += 1;
        match choice {
            0 => MessageDelta::Batch(
                (0..rng.pick(3))
                    .map(|_| random_delta(rng, depth - 1, seen))
                    .collect(),
            ),
            1 => MessageDelta::ToolPresentations(BTreeMap::from([(
                format!("call-{}", rng.pick(4)),
                ToolPresentation {
                    preview: random_token(rng),
                    ..Default::default()
                },
            )])),
            2 => MessageDelta::Text {
                index: slot_index(rng),
                delta: random_token(rng),
            },
            3 => MessageDelta::Thinking {
                index: slot_index(rng),
                delta: random_token(rng),
            },
            4 => MessageDelta::TextEnd {
                index: slot_index(rng),
                content: random_content(rng),
            },
            5 => MessageDelta::ThinkingEnd {
                index: slot_index(rng),
                content: random_content(rng),
            },
            6 => MessageDelta::ToolStart {
                index: slot_index(rng),
                id: format!("call-{}", rng.pick(4)),
                name: if rng.pick(2) == 0 { "read" } else { "bash" }.into(),
            },
            7 => MessageDelta::ToolArguments {
                index: slot_index(rng),
                delta: random_content(rng),
            },
            8 => MessageDelta::ToolEnd {
                index: slot_index(rng),
                block: random_block(rng),
            },
            _ => MessageDelta::Unknown {
                index: match rng.pick(8) {
                    0 | 1 => None,
                    2 => Some(usize::MAX),
                    _ => Some(slot_index(rng)),
                },
                raw: json!({"variant":"unknown","value":rng.next()}),
            },
        }
    }

    #[test]
    fn deterministic_delta_sequences_match_production_state() {
        let (mut draft, mut state) = pair(vec![tool_call("seed", "read")]);
        let mut rng = Lcg(0x5eed_5eed_1234_5678);
        let mut seen = [0usize; 10];
        for step in 0..240 {
            let delta = random_delta(&mut rng, 2, &mut seen);
            let timeline_start = state.timeline.len();
            let unplaced = draft.apply_delta(delta.clone());
            state.apply(SessionEvent::MessageUpdate { delta });
            let streamed = state
                .streaming
                .as_ref()
                .expect("MessageUpdate creates a streaming draft");
            assert_eq!(
                draft.blocks, streamed.blocks,
                "blocks diverged at step {step}"
            );
            assert_eq!(
                draft.tool_presentations, streamed.tool_presentations,
                "presentations diverged at step {step}"
            );
            let retained = state.timeline[timeline_start..]
                .iter()
                .filter_map(|item| match item {
                    TimelineItem::Unknown(item) => Some(item.raw.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                unplaced, retained,
                "unknown evidence diverged at step {step}"
            );
        }
        for (variant, count) in seen.iter().enumerate() {
            assert!(*count > 0, "random sequence missed delta variant {variant}");
        }
    }
}
