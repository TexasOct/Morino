//! Opt-in atomic admission for current and suspended sparse previews.
//!
//! This is a domain foundation only. Legacy [`ConversationState::apply`] keeps
//! its historical bounded suspended-preview eviction; [`ConversationState::try_apply`]
//! rejects an event before mutating visible state when the explicit budget
//! would be exceeded. [`ConversationState::check_preview_admission`] exposes the
//! same read-only preflight so a caller can admit before entering its own
//! mutation path.

use super::{ConversationState, StreamingMessage, stream_blocks::StreamingBlock};
use crate::session::event::SessionEvent;

/// Explicit conservative ceiling for total current plus suspended previews.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreviewBudget {
    pub max_previews: usize,
    pub max_payload_bytes: usize,
}

impl Default for PreviewBudget {
    fn default() -> Self {
        Self {
            max_previews: 128,
            max_payload_bytes: 8 * 1024 * 1024,
        }
    }
}

/// Measured sparse preview payload; not full event, timeline or process memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PreviewUsage {
    pub previews: usize,
    pub payload_bytes: usize,
}

/// Rejected admission carrying the unmodified event and the observed demand.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewAdmissionError {
    pub event: SessionEvent,
    pub required: PreviewUsage,
    pub budget: PreviewBudget,
}

impl ConversationState {
    /// Count every current and suspended sparse draft, including empty, hidden
    /// and anonymous previews. Only block payloads are measured.
    pub fn preview_usage(&self) -> PreviewUsage {
        self.suspended_streams
            .iter()
            .chain(self.streaming.iter())
            .fold(PreviewUsage::default(), |mut usage, draft| {
                usage.previews = usage.previews.saturating_add(1);
                usage.payload_bytes = usage
                    .payload_bytes
                    .saturating_add(preview_payload_bytes(draft));
                usage
            })
    }

    /// Check whether `event` would fit `budget` without mutating this state.
    ///
    /// `MessageStart`/`MessageUpdate` are measured against a private scratch
    /// state; other events cannot grow the preview set and always return `Ok`,
    /// even when current previews already exceed `budget`, so a `MessageEnd`
    /// can release pressure. A `MessageUpdate::Batch` is measured as one unit.
    /// The scratch preflight repeats preview merge/accounting work and may
    /// allocate an incoming payload; this is not zero-copy or end-to-end
    /// bounded intake.
    pub fn check_preview_admission(
        &self,
        event: &SessionEvent,
        budget: PreviewBudget,
    ) -> Result<(), PreviewUsage> {
        if !matches!(
            event,
            SessionEvent::MessageStart { .. } | SessionEvent::MessageUpdate { .. }
        ) {
            return Ok(());
        }
        let required = self.preview_usage_after(event);
        if required.previews > budget.max_previews
            || required.payload_bytes > budget.max_payload_bytes
        {
            return Err(required);
        }
        Ok(())
    }

    /// Apply an event only when the resulting previews fit `budget`.
    ///
    /// The event is preflighted with [`Self::check_preview_admission`], so a
    /// rejected event leaves bodies, phase, sequences, cursor and timeline
    /// untouched. A `MessageUpdate::Batch` is admitted or rejected as one unit.
    /// Other events apply directly without preview eviction so a `MessageEnd`
    /// can release pressure.
    #[allow(
        clippy::result_large_err,
        reason = "Admission refusal returns the owned original event unchanged"
    )]
    pub fn try_apply(
        &mut self,
        event: SessionEvent,
        budget: PreviewBudget,
    ) -> Result<(), PreviewAdmissionError> {
        if let Err(required) = self.check_preview_admission(&event, budget) {
            return Err(PreviewAdmissionError {
                event,
                required,
                budget,
            });
        }
        self.apply_with_preview_retention(event, true);
        Ok(())
    }

    fn preview_usage_after(&self, event: &SessionEvent) -> PreviewUsage {
        let mut scratch = Self {
            streaming: self.streaming.clone(),
            suspended_streams: self.suspended_streams.clone(),
            streaming_hidden: self.streaming_hidden,
            next_observation_sequence: self.next_observation_sequence,
            ..Self::default()
        };
        scratch.apply_with_preview_retention(event.clone(), true);
        scratch.preview_usage()
    }
}

fn preview_payload_bytes(draft: &StreamingMessage) -> usize {
    draft
        .blocks
        .values()
        .map(StreamingBlock::payload_bytes)
        .fold(0, usize::saturating_add)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{PreviewAdmissionError, PreviewBudget, PreviewUsage};
    use crate::session::{
        activity::ActivityState,
        conversation::{ConversationPhase, TimelineItem},
        event::SessionEvent,
        message::{ContentBlock, MessageDelta, MessageRole, MessageVisibility, NormalizedMessage},
        projection::{
            ConversationSnapshot, ConversationState, StreamingMessage,
            stream_blocks::StreamingBlock,
        },
    };

    const GENEROUS: PreviewBudget = PreviewBudget {
        max_previews: 64,
        max_payload_bytes: 1024 * 1024,
    };

    fn message(producer: Option<&str>, blocks: Vec<ContentBlock>) -> NormalizedMessage {
        let mut message =
            NormalizedMessage::new(MessageRole::Assistant, blocks, json!({"fixture": producer}));
        message.producer_message_id = producer.map(str::to_owned);
        message
    }

    fn start(producer: Option<&str>, blocks: Vec<ContentBlock>) -> SessionEvent {
        SessionEvent::MessageStart {
            message: message(producer, blocks),
        }
    }

    fn text_update(index: usize, delta: &str) -> SessionEvent {
        SessionEvent::MessageUpdate {
            delta: MessageDelta::Text {
                index,
                delta: delta.into(),
            },
        }
    }

    fn producer(draft: &StreamingMessage) -> Option<&str> {
        draft
            .message
            .as_ref()
            .and_then(|message| message.producer_message_id.as_deref())
    }

    #[test]
    fn count_budget_rejects_third_start_atomically_and_retry_applies_once() {
        let budget = PreviewBudget {
            max_previews: 2,
            max_payload_bytes: 64,
        };
        let mut state = ConversationState::default();
        state
            .try_apply(
                start(Some("a"), vec![ContentBlock::Text("body-a".into())]),
                budget,
            )
            .unwrap();
        state.try_apply(text_update(3, "sparse-a"), budget).unwrap();
        state
            .try_apply(
                start(Some("b"), vec![ContentBlock::Text("body-b".into())]),
                budget,
            )
            .unwrap();
        assert_eq!(
            state.preview_usage(),
            PreviewUsage {
                previews: 2,
                payload_bytes: 20
            }
        );

        let phase = state.phase.clone();
        let drafts = state.drafts.clone();
        let before = ConversationSnapshot::from(&state);
        let third = start(Some("c"), vec![ContentBlock::Text("body-c".into())]);
        let error = state.try_apply(third.clone(), budget).unwrap_err();
        assert_eq!(error.event, third);
        assert_eq!(
            error.required,
            PreviewUsage {
                previews: 3,
                payload_bytes: 26
            }
        );
        assert_eq!(ConversationSnapshot::from(&state), before);
        assert_eq!(state.phase, phase);
        assert_eq!(state.drafts, drafts);
        assert_eq!(producer(state.streaming.as_ref().unwrap()), Some("b"));

        let first = &state.suspended_streams[0];
        assert_eq!(producer(first), Some("a"));
        assert_eq!(first.blocks.len(), 2);
        assert!(
            matches!(first.blocks.get(&0), Some(StreamingBlock::Text(text)) if text == "body-a")
        );
        assert!(
            matches!(first.blocks.get(&3), Some(StreamingBlock::Text(text)) if text == "sparse-a")
        );
        let first_sequences = first.message.as_ref().unwrap().block_sequences.clone();
        assert_eq!(first_sequences.len(), 2);

        let PreviewAdmissionError { event, .. } = error;
        let retry = PreviewBudget {
            max_previews: 3,
            ..budget
        };
        state.try_apply(event, retry).unwrap();
        assert_eq!(state.suspended_streams.len(), 2);
        assert_eq!(producer(state.streaming.as_ref().unwrap()), Some("c"));
        assert_eq!(producer(&state.suspended_streams[1]), Some("b"));
        assert_eq!(
            state.suspended_streams[0]
                .message
                .as_ref()
                .unwrap()
                .block_sequences,
            first_sequences
        );
        assert_eq!(
            state.preview_usage(),
            PreviewUsage {
                previews: 3,
                payload_bytes: 26
            }
        );
    }

    #[test]
    fn byte_budget_counts_utf8_bytes_at_the_exact_boundary() {
        let text = "ééé";
        let expected = text.len();
        assert_ne!(expected, text.chars().count(), "fixture must be multibyte");
        let budget = PreviewBudget {
            max_previews: 8,
            max_payload_bytes: expected,
        };
        let mut accepted = ConversationState::default();
        accepted
            .try_apply(
                start(Some("a"), vec![ContentBlock::Text(text.into())]),
                budget,
            )
            .unwrap();
        assert_eq!(
            accepted.preview_usage(),
            PreviewUsage {
                previews: 1,
                payload_bytes: expected
            }
        );

        let mut rejected = ConversationState::default();
        let tight = PreviewBudget {
            max_payload_bytes: expected - 1,
            ..budget
        };
        let error = rejected
            .try_apply(
                start(Some("a"), vec![ContentBlock::Text(text.into())]),
                tight,
            )
            .unwrap_err();
        assert_eq!(
            error.required,
            PreviewUsage {
                previews: 1,
                payload_bytes: expected
            },
            "measured bytes, not character count"
        );
        assert!(rejected.streaming.is_none());
        assert_eq!(rejected.preview_usage(), PreviewUsage::default());
    }

    #[test]
    fn oversized_start_from_empty_rejects_without_touching_state() {
        let mut state = ConversationState::default();
        let before = ConversationSnapshot::from(&state);
        assert_eq!(before.observation_watermark, 0);
        let event = start(Some("big"), vec![ContentBlock::Text("0123456789".into())]);
        let error = state
            .try_apply(
                event.clone(),
                PreviewBudget {
                    max_previews: 4,
                    max_payload_bytes: 9,
                },
            )
            .unwrap_err();
        assert_eq!(error.event, event);
        assert_eq!(
            error.required,
            PreviewUsage {
                previews: 1,
                payload_bytes: 10
            }
        );
        assert_eq!(ConversationSnapshot::from(&state), before);
        assert_eq!(state.phase, ConversationPhase::Settled);
        assert!(state.streaming.is_none());
        assert_eq!(state.preview_usage(), PreviewUsage::default());
    }

    #[test]
    fn batch_admission_is_atomic_and_retries_every_child_once() {
        let mut state = ConversationState::default();
        state
            .try_apply(
                start(Some("a"), vec![]),
                PreviewBudget {
                    max_previews: 1,
                    max_payload_bytes: 0,
                },
            )
            .unwrap();
        let batch = SessionEvent::MessageUpdate {
            delta: MessageDelta::Batch(vec![
                MessageDelta::Text {
                    index: 0,
                    delta: "fit".into(),
                },
                MessageDelta::Thinking {
                    index: 1,
                    delta: "over".into(),
                },
            ]),
        };
        let before = ConversationSnapshot::from(&state);
        let error = state
            .try_apply(
                batch.clone(),
                PreviewBudget {
                    max_previews: 1,
                    max_payload_bytes: 3,
                },
            )
            .unwrap_err();
        assert_eq!(
            error.required,
            PreviewUsage {
                previews: 1,
                payload_bytes: 7
            }
        );
        assert_eq!(ConversationSnapshot::from(&state), before);
        let draft = state.streaming.as_ref().unwrap();
        assert!(draft.blocks.is_empty(), "no half-token survives rejection");
        assert!(draft.message.as_ref().unwrap().block_sequences.is_empty());

        let PreviewAdmissionError { event, .. } = error;
        let retry = PreviewBudget {
            max_previews: 1,
            max_payload_bytes: 7,
        };
        state.try_apply(event.clone(), retry).unwrap();
        let draft = state.streaming.as_ref().unwrap();
        assert!(matches!(draft.blocks.get(&0), Some(StreamingBlock::Text(text)) if text == "fit"));
        assert!(
            matches!(draft.blocks.get(&1), Some(StreamingBlock::Thinking(text)) if text == "over")
        );

        let duplicate = PreviewBudget {
            max_previews: 1,
            max_payload_bytes: 14,
        };
        state.try_apply(event, duplicate).unwrap();
        let draft = state.streaming.as_ref().unwrap();
        assert!(
            matches!(draft.blocks.get(&0), Some(StreamingBlock::Text(text)) if text == "fitfit")
        );
        assert!(
            matches!(draft.blocks.get(&1), Some(StreamingBlock::Thinking(text)) if text == "overover"),
            "unsequenced duplicate chunks still append twice"
        );
    }

    #[test]
    fn active_identified_previews_are_not_evicted_by_the_legacy_display_bound() {
        let budget = PreviewBudget {
            max_previews: 200,
            max_payload_bytes: 1024 * 1024,
        };
        let mut admitted = ConversationState::default();
        let mut legacy = ConversationState::default();
        for index in 0..130 {
            let producer = format!("p{index}");
            let blocks = vec![ContentBlock::Text(format!("b{index}"))];
            admitted
                .try_apply(start(Some(&producer), blocks.clone()), budget)
                .unwrap();
            legacy.apply(start(Some(&producer), blocks));
        }
        assert_eq!(
            admitted.preview_usage(),
            PreviewUsage {
                previews: 130,
                payload_bytes: 410
            }
        );
        assert_eq!(admitted.suspended_streams.len(), 129);
        assert_eq!(producer(&admitted.suspended_streams[0]), Some("p0"));

        assert_eq!(
            legacy.preview_usage(),
            PreviewUsage {
                previews: 130,
                payload_bytes: 410
            }
        );
        assert_eq!(
            legacy.suspended_streams.len(),
            129,
            "producer-identified drafts may still be continued or committed"
        );
        assert_eq!(producer(&legacy.suspended_streams[0]), Some("p0"));
    }

    #[test]
    fn identified_resume_preserves_sparse_blocks_and_anonymous_previews_stay_distinct() {
        let mut state = ConversationState::default();
        state
            .try_apply(
                start(
                    Some("a"),
                    vec![
                        ContentBlock::Text("a-body".into()),
                        ContentBlock::Thinking("a-thought".into()),
                    ],
                ),
                GENEROUS,
            )
            .unwrap();
        state.try_apply(text_update(3, "a-tail"), GENEROUS).unwrap();
        let resumed_metadata = state.streaming.as_ref().unwrap().message.clone().unwrap();
        let sequences = resumed_metadata.block_sequences.clone();
        let observation = resumed_metadata.observation_sequence;

        state
            .try_apply(
                start(Some("b"), vec![ContentBlock::Text("b-body".into())]),
                GENEROUS,
            )
            .unwrap();
        assert_eq!(state.suspended_streams.len(), 1);
        state.try_apply(start(Some("a"), vec![]), GENEROUS).unwrap();
        assert_eq!(state.suspended_streams.len(), 1);
        assert_eq!(producer(&state.suspended_streams[0]), Some("b"));

        let resumed = state.streaming.as_ref().unwrap();
        assert_eq!(producer(resumed), Some("a"));
        assert_eq!(
            resumed.message.as_ref().unwrap().observation_sequence,
            observation
        );
        assert_eq!(resumed.message.as_ref().unwrap().block_sequences, sequences);
        assert_eq!(
            resumed.blocks,
            [
                (0, StreamingBlock::Text("a-body".into())),
                (1, StreamingBlock::Thinking("a-thought".into())),
                (3, StreamingBlock::Text("a-tail".into())),
            ]
            .into_iter()
            .collect()
        );

        let mut anonymous = ConversationState::default();
        anonymous
            .try_apply(
                start(None, vec![ContentBlock::Text("same".into())]),
                GENEROUS,
            )
            .unwrap();
        let first_sequence = anonymous
            .streaming
            .as_ref()
            .unwrap()
            .message
            .as_ref()
            .unwrap()
            .observation_sequence;
        anonymous
            .try_apply(
                start(None, vec![ContentBlock::Text("same".into())]),
                GENEROUS,
            )
            .unwrap();
        let second_sequence = anonymous
            .streaming
            .as_ref()
            .unwrap()
            .message
            .as_ref()
            .unwrap()
            .observation_sequence;
        assert_ne!(first_sequence, second_sequence);
        assert_eq!(anonymous.preview_usage().previews, 2);
        let old = &anonymous.suspended_streams[0];
        assert!(old.closed);
        assert_eq!(old.state, Some(ActivityState::Interrupted));
        let old_metadata = old.message.as_ref().unwrap();
        assert_eq!(old_metadata.producer_message_id, None);
        assert_eq!(old_metadata.source_entry_id, None);
        let current_metadata = anonymous
            .streaming
            .as_ref()
            .unwrap()
            .message
            .as_ref()
            .unwrap();
        assert_eq!(current_metadata.producer_message_id, None);
        assert_eq!(current_metadata.source_entry_id, None);
        assert!(matches!(
            anonymous.streaming.as_ref().unwrap().blocks.get(&0),
            Some(StreamingBlock::Text(text)) if text == "same"
        ));
    }

    #[test]
    fn message_end_releases_the_current_preview_without_reclassifying_commit() {
        let mut state = ConversationState::default();
        let budget = PreviewBudget {
            max_previews: 2,
            max_payload_bytes: 64,
        };
        state
            .try_apply(
                start(Some("a"), vec![ContentBlock::Text("a-body".into())]),
                budget,
            )
            .unwrap();
        state
            .try_apply(
                start(Some("b"), vec![ContentBlock::Text("b-body".into())]),
                budget,
            )
            .unwrap();
        assert_eq!(
            state.preview_usage(),
            PreviewUsage {
                previews: 2,
                payload_bytes: 12
            }
        );

        let suspended_before = state.suspended_streams.clone();
        state
            .try_apply(
                SessionEvent::MessageEnd {
                    message: message(Some("b"), vec![ContentBlock::Text("b-final".into())]),
                },
                PreviewBudget {
                    max_previews: 0,
                    max_payload_bytes: 0,
                },
            )
            .unwrap();
        assert!(state.streaming.is_none());
        assert_eq!(
            state.preview_usage(),
            PreviewUsage {
                previews: 1,
                payload_bytes: 6
            }
        );
        assert_eq!(
            state.suspended_streams, suspended_before,
            "an unrelated suspended preview is untouched"
        );
        assert!(matches!(
            state.suspended_streams[0].blocks.get(&0),
            Some(StreamingBlock::Text(text)) if text == "a-body"
        ));
        assert_eq!(state.phase, ConversationPhase::Streaming);
        assert!(matches!(
            state.timeline.last(),
            Some(TimelineItem::Message(message)) if message.plain_text() == "b-final"
        ));
        assert!(
            !state
                .timeline
                .iter()
                .any(|item| matches!(item, TimelineItem::HistoryMessage(_))),
            "a live end stays live evidence"
        );
    }

    #[test]
    fn preview_usage_measures_sparse_block_payload_only() {
        let blocks = vec![
            ContentBlock::Text("é".into()),
            ContentBlock::Thinking("abcd".into()),
            ContentBlock::Image {
                mime_type: Some("image/png".into()),
                data: Some("AAAA".into()),
            },
            ContentBlock::ToolCall {
                id: "tool-id".into(),
                name: "shell".into(),
                arguments: json!({"k":"v"}).into(),
                argument_buffer: "partial".into(),
            },
            ContentBlock::Unknown(json!({"u":true}).into()),
        ];
        let expected = 2 + 4 + (9 + 4) + (7 + 5 + 9 + 7) + 10;
        assert_eq!(expected, 57);
        let budget = PreviewBudget {
            max_previews: usize::MAX,
            max_payload_bytes: usize::MAX,
        };
        let mut state = ConversationState::default();
        state.try_apply(start(Some("a"), blocks), budget).unwrap();
        assert_eq!(
            state.preview_usage(),
            PreviewUsage {
                previews: 1,
                payload_bytes: expected
            }
        );

        let mut hidden = ConversationState::default();
        let mut metadata = message(None, vec![]);
        metadata.visibility = MessageVisibility::Hidden;
        hidden
            .try_apply(SessionEvent::MessageStart { message: metadata }, budget)
            .unwrap();
        assert_eq!(
            hidden.preview_usage(),
            PreviewUsage {
                previews: 1,
                payload_bytes: 0
            },
            "empty hidden anonymous previews still count"
        );
        hidden
            .try_apply(start(None, vec![ContentBlock::Text("x".into())]), budget)
            .unwrap();
        assert_eq!(
            hidden.preview_usage(),
            PreviewUsage {
                previews: 1,
                payload_bytes: 1
            }
        );
    }

    #[test]
    fn read_only_check_agrees_with_try_apply_and_leaves_state_unchanged() {
        let budget = PreviewBudget {
            max_previews: 2,
            max_payload_bytes: 64,
        };
        let mut state = ConversationState::default();
        state
            .try_apply(
                start(Some("a"), vec![ContentBlock::Text("a".into())]),
                budget,
            )
            .unwrap();
        state
            .try_apply(
                start(Some("b"), vec![ContentBlock::Text("b".into())]),
                budget,
            )
            .unwrap();
        let before = ConversationSnapshot::from(&state);

        let accepted = text_update(0, "ok");
        assert_eq!(state.check_preview_admission(&accepted, budget), Ok(()));
        assert_eq!(ConversationSnapshot::from(&state), before);
        state.try_apply(accepted, budget).unwrap();
        let after_accept = ConversationSnapshot::from(&state);

        let rejected = start(Some("c"), vec![ContentBlock::Text("c".into())]);
        let required = PreviewUsage {
            previews: 3,
            payload_bytes: 5,
        };
        assert_eq!(
            state.check_preview_admission(&rejected, budget),
            Err(required)
        );
        assert_eq!(ConversationSnapshot::from(&state), after_accept);
        let error = state.try_apply(rejected, budget).unwrap_err();
        assert_eq!(error.required, required);
        assert_eq!(ConversationSnapshot::from(&state), after_accept);
    }

    #[test]
    fn read_only_check_bypasses_budget_for_non_growth_events() {
        let mut state = ConversationState::default();
        state.apply(start(Some("a"), vec![ContentBlock::Text("a".into())]));
        state.apply(start(Some("b"), vec![ContentBlock::Text("b".into())]));
        let over = PreviewBudget {
            max_previews: 1,
            max_payload_bytes: 1,
        };
        let before = ConversationSnapshot::from(&state);

        let growth = text_update(0, "x");
        assert_eq!(
            state.check_preview_admission(&growth, over),
            Err(PreviewUsage {
                previews: 2,
                payload_bytes: 3
            })
        );
        assert_eq!(ConversationSnapshot::from(&state), before);

        let end = SessionEvent::MessageEnd {
            message: message(Some("b"), vec![ContentBlock::Text("done".into())]),
        };
        assert_eq!(state.check_preview_admission(&end, over), Ok(()));
        assert_eq!(ConversationSnapshot::from(&state), before);
        state.try_apply(end, over).unwrap();
    }
}
