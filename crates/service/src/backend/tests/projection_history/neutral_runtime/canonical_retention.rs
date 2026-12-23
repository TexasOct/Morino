//! A correlated history receipt proves source scope, not independent persistence.
//!
//! The source fence can prove that a reply belongs to the current session
//! source. It cannot prove that the history read independently observed the
//! producer message that an open preview already carries. Exact preview bodies
//! therefore keep their custody across a correlated history application.
use octarium_agent_protocol::{
    AgentEnvelope, AgentEvent, AgentResponse, HistoryAnchor, ResponsePayload, SessionIntent,
    SessionOperation,
};
use octarium_domain::{
    TimelineItem,
    session::{
        event::SessionEvent,
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{ContentBlock, MessageRole, NormalizedMessage},
        projection::{PreviewUsage, StreamingMessage},
    },
};
use serde_json::json;

use super::*;

/// Delivers a synthetic neutral batch through the backend-owned poll. The
/// runtime drain in [`deliver_neutral`] would consume the receipt edge here.
fn deliver_through_pump(h: &mut Harness, events: Vec<AgentEnvelope>) {
    h.worker.inner.pump();
    h.trace.lock().unwrap().neutral_events.extend(events);
    h.worker.state.services.runtime.request_poll();
    h.run_jobs();
    h.worker.inner.pump();
}

fn assistant_start(text: &str, producer: &str) -> NormalizedMessage {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.into())],
        json!({
            "role": "assistant",
            "content": [{"type": "text", "text": text}],
        }),
    );
    message.producer_message_id = Some(producer.into());
    message
}

fn draft_producer(draft: &StreamingMessage) -> Option<&str> {
    draft
        .message
        .as_ref()
        .and_then(|message| message.producer_message_id.as_deref())
}

#[test]
fn correlated_history_without_persistence_proof_keeps_exact_preview_custody() {
    for suspended in [false, true] {
        let (mut h, key, generation) = started_for_projection();
        h.settle_attached_settings(&key);

        let body_a = format!("custody preview a suspended={suspended}");
        let canonical_a = assistant_start(&body_a, "custody-producer-a");
        deliver_through_pump(
            &mut h,
            vec![envelope(
                &key,
                generation,
                AgentEvent::Session(SessionEvent::MessageStart {
                    message: canonical_a.clone(),
                }),
            )],
        );

        let body_b = format!("custody preview b suspended={suspended}");
        if suspended {
            deliver_through_pump(
                &mut h,
                vec![envelope(
                    &key,
                    generation,
                    AgentEvent::Session(SessionEvent::MessageStart {
                        message: assistant_start(&body_b, "custody-producer-b"),
                    }),
                )],
            );
        }

        let before = public_snapshot(&mut h, &key).conversation;
        let draft_a = if suspended {
            assert_eq!(
                before.streaming.as_ref().and_then(draft_producer),
                Some("custody-producer-b"),
                "suspended=true: the distinct B start must own the current preview"
            );
            before
                .suspended_streams
                .iter()
                .find(|draft| draft_producer(draft) == Some("custody-producer-a"))
                .expect("suspended=true: A must be retained as the suspended preview")
        } else {
            assert!(before.suspended_streams.is_empty());
            before
                .streaming
                .as_ref()
                .expect("suspended=false: A must own the current preview")
        };
        assert_eq!(draft_producer(draft_a), Some("custody-producer-a"));
        assert!(
            draft_a
                .blocks
                .get(&0)
                .is_some_and(|block| block.matches_content(&ContentBlock::Text(body_a.clone()))),
            "suspended={suspended}: draft A must expose its exact typed text block"
        );
        assert!(
            before.history_entries.is_empty(),
            "suspended={suspended}: no history was read yet"
        );
        assert!(
            !before.timeline.iter().any(|item| matches!(
                item,
                TimelineItem::HistoryMessage(message)
                    if message.source_entry_id.as_deref() == Some("custody-native-a")
            )),
            "suspended={suspended}: A must not already be native history"
        );

        let before_streaming = before.streaming.clone();
        let before_suspended = before.suspended_streams.clone();
        let before_usage = h.worker.state.sessions.sessions[&key.session]
            .conversation()
            .preview_usage();
        let expected_bytes = body_a.len() + if suspended { body_b.len() } else { 0 };
        assert_eq!(
            before_usage,
            PreviewUsage {
                previews: if suspended { 2 } else { 1 },
                payload_bytes: expected_bytes,
            },
            "suspended={suspended}: the fixture owns exactly the expected preview payload"
        );

        let receipt = h
            .worker
            .send_history_read(
                &key.session,
                SessionIntent::ReadHistory {
                    anchor: HistoryAnchor::Head,
                },
            )
            .unwrap()
            .expect("accepted history read");
        let mut native_a = canonical_a.clone();
        native_a.source_entry_id = Some("custody-native-a".into());
        let batch = HistoryBatch {
            entries: vec![SessionEntry {
                meta: EntryMeta::new(
                    Some("custody-native-a".into()),
                    None,
                    None,
                    native_a.raw.clone(),
                ),
                kind: SessionEntryKind::Message(native_a.clone()),
            }],
            leaf_id: Some("custody-native-a".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        };
        deliver_through_pump(
            &mut h,
            vec![envelope(
                &key,
                generation,
                AgentEvent::Response(Box::new(AgentResponse {
                    id: Some(receipt),
                    command: Some(SessionOperation::ReadHistory),
                    success: true,
                    error: None,
                    payload: ResponsePayload::History(Some(batch)),
                    selection_metadata: None,
                    output: None,
                })),
            )],
        );

        let after = public_snapshot(&mut h, &key).conversation;
        assert_eq!(
            after.last_entry_id.as_deref(),
            Some("custody-native-a"),
            "suspended={suspended}: the correlated batch must advance the history cursor"
        );
        assert_eq!(
            after.leaf_id.as_deref(),
            Some("custody-native-a"),
            "suspended={suspended}: the correlated batch must own the leaf"
        );
        let history: Vec<&NormalizedMessage> = after
            .timeline
            .iter()
            .filter_map(|item| match item {
                TimelineItem::HistoryMessage(message) => Some(message),
                _ => None,
            })
            .collect();
        assert_eq!(
            history.len(),
            1,
            "suspended={suspended}: exactly one history message is applied"
        );
        let history = history[0];
        assert_eq!(history.source_entry_id.as_deref(), Some("custody-native-a"));
        assert_eq!(
            history.producer_message_id.as_deref(),
            Some("custody-producer-a")
        );
        assert_eq!(history.raw, native_a.raw);
        assert_eq!(history.blocks, vec![ContentBlock::Text(body_a.clone())]);

        assert_eq!(
            after.streaming, before_streaming,
            "suspended={suspended}: source correlation must not retire or alter the current preview"
        );
        assert_eq!(
            after.suspended_streams, before_suspended,
            "suspended={suspended}: source correlation must not retire or alter suspended previews"
        );
        assert_eq!(
            h.worker.state.sessions.sessions[&key.session]
                .conversation()
                .preview_usage(),
            before_usage,
            "suspended={suspended}: exact preview payload custody must remain unchanged"
        );
    }
}
