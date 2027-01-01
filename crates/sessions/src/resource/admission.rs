//! Opt-in atomic admission for runtime preview growth.
//!
//! [`SessionResource::try_route_runtime_event`] preflights a growing
//! `Session(MessageStart)`/`Session(MessageUpdate)` against the domain's fixed
//! default preview budget before entering the legacy routing path. This is an
//! additive seam: production callers still use
//! [`SessionResource::route_runtime_event`], non-growth events are unchanged,
//! and a rejected growth event is returned exactly as received.
//! [`SessionResource::check_runtime_event_admission`] exposes the same fixed
//! default preflight as a borrowed, read-only check so a queue can admit its
//! front event without transferring it on rejection.

use morino_domain::session::projection::{PreviewBudget, PreviewUsage};

use crate::runtime::AgentEnvelope;

/// Rejected preview growth carrying the exact original envelope and observed
/// demand.
#[derive(Debug)]
pub struct RuntimePreviewAdmissionError {
    pub event: AgentEnvelope,
    pub required: PreviewUsage,
    pub budget: PreviewBudget,
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, time::Instant};

    use morino_agent_protocol::{
        AgentEnvelope, AgentEvent, AgentObservation, AgentResponse, ResponsePayload,
    };
    use morino_domain::{
        ConversationPhase, RuntimeState, SessionId, SessionSummary, StreamingMessage,
        session::{
            event::SessionEvent,
            message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
            projection::{ConversationSnapshot, PreviewBudget, PreviewUsage, StreamingBlock},
            provenance::TranscriptSnapshot,
        },
    };
    use serde_json::json;

    use super::super::{
        EventRejection, RoutedEvent, RuntimePreviewAdmissionError, SessionResource,
    };

    const MIB: usize = 1024 * 1024;

    fn summary(id: &str) -> SessionSummary {
        SessionSummary {
            id: SessionId::new(id),
            session_file: None,
            workspace_root: PathBuf::from("/workspace"),
            name: None,
            first_message: None,
            name_display: None,
            last_activity: 0,
            runtime_state: RuntimeState::Idle,
            unread_activity: false,
        }
    }

    fn resource(id: &str) -> SessionResource {
        let mut resource = SessionResource::new(summary(id));
        resource.attach_runtime(1).unwrap();
        resource
    }

    fn message(role: MessageRole, producer: &str, body: &str) -> NormalizedMessage {
        let mut message = NormalizedMessage::new(
            role,
            vec![ContentBlock::Text(body.into())],
            json!({"fixture":"preview-admission"}),
        );
        message.producer_message_id = Some(producer.into());
        message
    }

    fn envelope(resource: &SessionResource, event: SessionEvent) -> AgentEnvelope {
        AgentEnvelope {
            session_id: resource.session_id().clone(),
            generation: 1,
            observation: AgentObservation::synthetic(),
            kind: AgentEvent::Session(event),
        }
    }

    fn start(resource: &SessionResource, producer: &str, body: &str) -> AgentEnvelope {
        envelope(
            resource,
            SessionEvent::MessageStart {
                message: message(MessageRole::Assistant, producer, body),
            },
        )
    }

    fn user_start(resource: &SessionResource, producer: &str, body: &str) -> AgentEnvelope {
        envelope(
            resource,
            SessionEvent::MessageStart {
                message: message(MessageRole::User, producer, body),
            },
        )
    }

    fn update(resource: &SessionResource, delta: &str) -> AgentEnvelope {
        envelope(
            resource,
            SessionEvent::MessageUpdate {
                delta: MessageDelta::Text {
                    index: 0,
                    delta: delta.into(),
                },
            },
        )
    }

    fn text_end(resource: &SessionResource, index: usize, content: &str) -> AgentEnvelope {
        envelope(
            resource,
            SessionEvent::MessageUpdate {
                delta: MessageDelta::TextEnd {
                    index,
                    content: content.into(),
                },
            },
        )
    }

    fn end_with_sparse(
        resource: &SessionResource,
        producer: &str,
        body: &str,
        sparse: &str,
    ) -> AgentEnvelope {
        let mut message = NormalizedMessage::new(
            MessageRole::Assistant,
            vec![
                ContentBlock::Text(body.into()),
                ContentBlock::Text(String::new()),
                ContentBlock::Text(String::new()),
                ContentBlock::Text(sparse.into()),
            ],
            json!({"fixture":"preview-admission"}),
        );
        message.producer_message_id = Some(producer.into());
        envelope(resource, SessionEvent::MessageEnd { message })
    }

    /// Committed revisions plus summary and conversation state.
    fn state(
        resource: &SessionResource,
    ) -> (
        SessionSummary,
        ConversationSnapshot,
        TranscriptSnapshot,
        u64,
        u64,
    ) {
        (
            resource.summary.clone(),
            ConversationSnapshot::from(resource.conversation()),
            resource.transcript_revision().snapshot(),
            resource.prompt_history_revision(),
            resource.queue_source_revision(),
        )
    }

    fn text(draft: &StreamingMessage) -> Option<String> {
        draft.blocks.get(&0).and_then(|block| match block {
            StreamingBlock::Text(text) => Some(text.to_string()),
            _ => None,
        })
    }

    fn text_at(draft: &StreamingMessage, index: usize) -> Option<String> {
        draft.blocks.get(&index).and_then(|block| match block {
            StreamingBlock::Text(text) => Some(text.to_string()),
            _ => None,
        })
    }

    #[test]
    fn count_pressure_returns_the_exact_envelope_and_retries_after_matching_end() {
        let mut resource = resource("preview-count");
        let body = |index: usize| format!("body-{index}");
        let sparse = |index: usize| format!("sparse-{index}");
        let expected_bytes: usize = (0..128)
            .map(|index| body(index).len() + sparse(index).len())
            .sum();
        for index in 0..128 {
            let event = start(&resource, &format!("p{index}"), &body(index));
            assert_eq!(
                resource.try_route_runtime_event(event).unwrap(),
                RoutedEvent::Applied
            );
            let event = text_end(&resource, 3, &sparse(index));
            assert_eq!(
                resource.try_route_runtime_event(event).unwrap(),
                RoutedEvent::Applied
            );
        }
        assert_eq!(
            resource.conversation().preview_usage(),
            PreviewUsage {
                previews: 128,
                payload_bytes: expected_bytes
            }
        );
        let snapshot = ConversationSnapshot::from(resource.conversation());
        assert_eq!(snapshot.suspended_streams.len(), 127);
        assert_eq!(
            text(&snapshot.suspended_streams[0]).as_deref(),
            Some("body-0")
        );
        assert_eq!(
            text(snapshot.streaming.as_ref().unwrap()).as_deref(),
            Some("body-127")
        );
        for index in 0..128 {
            let expected = sparse(index);
            assert_eq!(
                snapshot
                    .suspended_streams
                    .iter()
                    .chain(snapshot.streaming.iter())
                    .filter(|draft| text_at(draft, 3).as_deref() == Some(expected.as_str()))
                    .count(),
                1,
                "draft {index} sparse slot 3 must occur exactly once across previews"
            );
        }
        let first = &snapshot.suspended_streams[0];
        let first_sparse = text_at(first, 3);
        let first_sequences = first.message.as_ref().unwrap().block_sequences.clone();
        let first_observation = first.message.as_ref().unwrap().observation_sequence;
        assert_eq!(first_sparse.as_deref(), Some(sparse(0).as_str()));
        assert!(first_sequences.contains_key(&3));
        assert!(first_observation.is_some());

        let before = state(&resource);
        let before_runtime = resource.runtime.clone();
        let before_clocks = resource.tool_clocks.clone();
        let before_settings = (
            resource.settings.context,
            resource.settings.confirmed.clone(),
            resource.settings.runtime_confirmed,
            resource.settings.synchronized,
        );
        let rejected = start(&resource, "p128", &body(128));
        let required = PreviewUsage {
            previews: 129,
            payload_bytes: expected_bytes + body(128).len(),
        };
        let error: RuntimePreviewAdmissionError = resource
            .try_route_runtime_event(rejected.clone())
            .unwrap_err();
        assert_eq!(error.event, rejected);
        assert_eq!(error.event.observation, rejected.observation);
        assert_eq!(error.required, required);
        assert_eq!(error.budget, PreviewBudget::default());
        assert_eq!(state(&resource), before);
        assert_eq!(resource.runtime, before_runtime);
        assert_eq!(resource.tool_clocks, before_clocks);
        assert_eq!(
            (
                resource.settings.context,
                resource.settings.confirmed.clone(),
                resource.settings.runtime_confirmed,
                resource.settings.synchronized,
            ),
            before_settings
        );
        assert_eq!(
            text(
                ConversationSnapshot::from(resource.conversation())
                    .suspended_streams
                    .first()
                    .unwrap()
            )
            .as_deref(),
            Some("body-0"),
            "the rejected preview must not evict the first body"
        );
        let rejected_snapshot = ConversationSnapshot::from(resource.conversation());
        let first_after_rejection = &rejected_snapshot.suspended_streams[0];
        assert_eq!(
            text_at(first_after_rejection, 3).as_deref(),
            Some(sparse(0).as_str())
        );
        assert_eq!(
            first_after_rejection
                .message
                .as_ref()
                .unwrap()
                .block_sequences,
            first_sequences
        );
        assert_eq!(
            first_after_rejection
                .message
                .as_ref()
                .unwrap()
                .observation_sequence,
            first_observation
        );

        let retry = resource.try_route_runtime_event(rejected.clone());
        assert_eq!(retry.unwrap_err().required, required);
        assert_eq!(state(&resource), before);

        let released = end_with_sparse(&resource, "p127", &body(127), &sparse(127));
        assert_eq!(
            resource.try_route_runtime_event(released).unwrap(),
            RoutedEvent::Applied
        );
        assert_eq!(
            resource.conversation().preview_usage(),
            PreviewUsage {
                previews: 127,
                payload_bytes: expected_bytes - body(127).len() - sparse(127).len()
            }
        );

        assert_eq!(
            resource.try_route_runtime_event(rejected).unwrap(),
            RoutedEvent::Applied
        );
        assert_eq!(
            resource.conversation().preview_usage(),
            PreviewUsage {
                previews: 128,
                payload_bytes: expected_bytes - body(127).len() - sparse(127).len()
                    + body(128).len()
            }
        );
        let snapshot = ConversationSnapshot::from(resource.conversation());
        assert_eq!(snapshot.suspended_streams.len(), 127);
        assert_eq!(
            text(&snapshot.suspended_streams[0]).as_deref(),
            Some("body-0")
        );
        assert_eq!(
            snapshot
                .suspended_streams
                .iter()
                .filter(|draft| text(draft).as_deref() == Some("body-0"))
                .count(),
            1
        );
        assert_eq!(
            text(snapshot.streaming.as_ref().unwrap()).as_deref(),
            Some("body-128")
        );
        let first_after_retry = &snapshot.suspended_streams[0];
        assert_eq!(
            text_at(first_after_retry, 3).as_deref(),
            Some(sparse(0).as_str())
        );
        assert_eq!(
            first_after_retry.message.as_ref().unwrap().block_sequences,
            first_sequences
        );
        assert_eq!(
            first_after_retry
                .message
                .as_ref()
                .unwrap()
                .observation_sequence,
            first_observation
        );
        assert!(
            !snapshot.streaming.as_ref().unwrap().blocks.contains_key(&3),
            "a retried original start must not gain sparse bytes"
        );
    }

    #[test]
    fn exact_eight_mib_utf8_payload_is_admitted_and_one_more_byte_is_refused() {
        let mut resource = resource("preview-bytes");
        let body = "é".repeat((8 * MIB) / 2);
        assert_eq!(body.len(), 8 * MIB);
        let event = start(&resource, "p0", &body);
        assert_eq!(
            resource.try_route_runtime_event(event).unwrap(),
            RoutedEvent::Applied
        );
        assert_eq!(
            resource.conversation().preview_usage(),
            PreviewUsage {
                previews: 1,
                payload_bytes: 8 * MIB
            }
        );

        let before = state(&resource);
        let before_runtime = resource.runtime.clone();
        let before_clocks = resource.tool_clocks.clone();
        let before_settings = (
            resource.settings.context,
            resource.settings.confirmed.clone(),
            resource.settings.runtime_confirmed,
            resource.settings.synchronized,
        );
        let over = update(&resource, "x");
        let error = resource.try_route_runtime_event(over.clone()).unwrap_err();
        assert_eq!(error.event, over);
        assert_eq!(
            error.required,
            PreviewUsage {
                previews: 1,
                payload_bytes: 8 * MIB + 1
            }
        );
        assert_eq!(error.budget, PreviewBudget::default());
        assert_eq!(state(&resource), before);
        assert_eq!(resource.runtime, before_runtime);
        assert_eq!(resource.tool_clocks, before_clocks);
        assert_eq!(
            (
                resource.settings.context,
                resource.settings.confirmed.clone(),
                resource.settings.runtime_confirmed,
                resource.settings.synchronized,
            ),
            before_settings
        );
        assert_eq!(
            resource.conversation().preview_usage(),
            PreviewUsage {
                previews: 1,
                payload_bytes: 8 * MIB
            }
        );
    }

    #[test]
    fn oversized_first_user_start_does_not_cache_title_or_advance_revisions() {
        let mut resource = resource("preview-title");
        assert!(resource.summary.first_message.is_none());
        let before = state(&resource);
        let before_runtime = resource.runtime.clone();
        let before_stream = resource.transcript_revision().snapshot().stream;
        let before_prompt = resource.prompt_history_revision();
        let before_queue = resource.queue_source_revision();
        let event = user_start(&resource, "user-0", &"a".repeat(8 * MIB + 1));
        let error = resource.try_route_runtime_event(event.clone()).unwrap_err();
        assert_eq!(error.event, event);
        assert_eq!(
            error.required,
            PreviewUsage {
                previews: 1,
                payload_bytes: 8 * MIB + 1
            }
        );

        assert_eq!(state(&resource), before);
        assert_eq!(resource.runtime, before_runtime);
        assert!(resource.summary.first_message.is_none());
        assert_eq!(
            resource.conversation().phase,
            ConversationPhase::Settled,
            "a rejected first start must not advance the phase"
        );
        assert_eq!(
            resource.transcript_revision().snapshot().stream,
            before_stream
        );
        assert_eq!(resource.prompt_history_revision(), before_prompt);
        assert_eq!(resource.queue_source_revision(), before_queue);
        assert_eq!(
            resource.conversation().preview_usage(),
            PreviewUsage::default()
        );
    }

    #[test]
    fn rejected_batch_leaves_no_first_child_token_or_sequence() {
        let mut resource = resource("preview-batch");
        let body = "a".repeat(8 * MIB - 1);
        let event = start(&resource, "p0", &body);
        assert_eq!(
            resource.try_route_runtime_event(event).unwrap(),
            RoutedEvent::Applied
        );
        let before = state(&resource);
        let before_sequences = ConversationSnapshot::from(resource.conversation())
            .streaming
            .as_ref()
            .unwrap()
            .message
            .as_ref()
            .unwrap()
            .block_sequences
            .clone();
        let batch = envelope(
            &resource,
            SessionEvent::MessageUpdate {
                delta: MessageDelta::Batch(vec![
                    MessageDelta::Text {
                        index: 0,
                        delta: "x".into(),
                    },
                    MessageDelta::Text {
                        index: 1,
                        delta: "y".into(),
                    },
                ]),
            },
        );
        let error = resource.try_route_runtime_event(batch.clone()).unwrap_err();
        assert_eq!(error.event, batch);
        assert_eq!(
            error.required,
            PreviewUsage {
                previews: 1,
                payload_bytes: 8 * MIB + 1
            }
        );
        assert_eq!(state(&resource), before);

        let snapshot = ConversationSnapshot::from(resource.conversation());
        let draft = snapshot.streaming.as_ref().unwrap();
        assert_eq!(draft.blocks.len(), 1, "the whole batch must be rejected");
        assert_eq!(text(draft).as_deref(), Some(body.as_str()));
        assert!(!draft.blocks.contains_key(&1));
        assert_eq!(
            draft.message.as_ref().unwrap().block_sequences,
            before_sequences,
            "the rejected first child must not consume a sequence"
        );
    }

    #[test]
    fn stale_foreign_and_closing_growth_are_rejected_not_budget_errors() {
        let mut resource = resource("preview-invalid");
        let oversized =
            |resource: &SessionResource| user_start(resource, "user-0", &"a".repeat(8 * MIB + 1));
        let before = ConversationSnapshot::from(resource.conversation());

        let mut stale = oversized(&resource);
        stale.generation = 2;
        assert_eq!(
            resource.try_route_runtime_event(stale).unwrap(),
            RoutedEvent::Rejected(EventRejection::StaleGeneration)
        );

        let mut foreign = oversized(&resource);
        foreign.session_id = SessionId::new("other-session");
        assert_eq!(
            resource.try_route_runtime_event(foreign).unwrap(),
            RoutedEvent::Rejected(EventRejection::ForeignSession)
        );
        assert_eq!(
            ConversationSnapshot::from(resource.conversation()),
            before,
            "invalid routes must not touch the conversation"
        );

        let settled = envelope(&resource, SessionEvent::AgentSettled);
        assert_eq!(resource.route_runtime_event(settled), RoutedEvent::Applied);
        assert_eq!(resource.runtime_state(), &RuntimeState::Idle);
        let before_close = ConversationSnapshot::from(resource.conversation());

        let now = Instant::now();
        assert!(matches!(
            resource.request_close(now),
            super::super::CloseRequest::ReleaseRuntime { generation: 1 }
        ));
        assert_eq!(
            resource
                .try_route_runtime_event(oversized(&resource))
                .unwrap(),
            RoutedEvent::Rejected(EventRejection::Closing)
        );
        assert_eq!(
            ConversationSnapshot::from(resource.conversation()),
            before_close,
            "an invalid closing route must not touch the conversation"
        );
    }

    #[test]
    fn rpc_response_and_exit_are_unchanged_at_count_pressure() {
        let mut resource = resource("preview-pressure-control");
        for index in 0..128 {
            let event = start(&resource, &format!("p{index}"), &format!("body-{index}"));
            resource.try_route_runtime_event(event).unwrap();
        }
        let before = ConversationSnapshot::from(resource.conversation());
        let response = AgentResponse {
            id: Some("rpc-1".into()),
            command: None,
            success: true,
            error: None,
            payload: ResponsePayload::Ack,
            selection_metadata: None,
            output: None,
        };
        match resource
            .try_route_runtime_event(AgentEnvelope {
                session_id: resource.session_id().clone(),
                generation: 1,
                observation: AgentObservation::synthetic(),
                kind: AgentEvent::Response(Box::new(response.clone())),
            })
            .unwrap()
        {
            RoutedEvent::RpcResponse(actual) => assert_eq!(*actual, response),
            other => panic!("expected an RPC response handoff, got {other:?}"),
        }
        assert_eq!(
            ConversationSnapshot::from(resource.conversation()),
            before,
            "a response handoff must not touch the conversation"
        );

        assert!(resource.has_runtime());
        assert_eq!(
            resource
                .try_route_runtime_event(AgentEnvelope {
                    session_id: resource.session_id().clone(),
                    generation: 1,
                    observation: AgentObservation::synthetic(),
                    kind: AgentEvent::Exited { code: Some(7) },
                })
                .unwrap(),
            RoutedEvent::RuntimeExited { code: Some(7) }
        );
        assert!(!resource.has_runtime());
    }

    #[test]
    fn unsequenced_duplicate_chunks_still_append_twice_through_admission() {
        let mut resource = resource("preview-duplicate");
        let event = start(&resource, "p0", "a");
        resource.try_route_runtime_event(event).unwrap();
        for delta in ["b", "b"] {
            let event = update(&resource, delta);
            assert_eq!(
                resource.try_route_runtime_event(event).unwrap(),
                RoutedEvent::Applied
            );
        }
        let snapshot = ConversationSnapshot::from(resource.conversation());
        assert_eq!(
            text(snapshot.streaming.as_ref().unwrap()).as_deref(),
            Some("abb")
        );
        assert_eq!(
            resource.conversation().preview_usage(),
            PreviewUsage {
                previews: 1,
                payload_bytes: 3
            }
        );
    }
}
