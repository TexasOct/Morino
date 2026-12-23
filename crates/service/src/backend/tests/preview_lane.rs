//! Production worker admission of runtime preview growth.
//!
//! The domain rejects the 129th concurrent preview under its 128-preview
//! budget. The worker must keep that original event and every suffix event in
//! the service FIFO; a later preview barrier cannot overtake or free capacity.

use octarium_agent_protocol::{AgentEnvelope, AgentEvent, AgentObservation};
use octarium_api::SessionKey;
use octarium_domain::session::{
    event::SessionEvent,
    message::{ContentBlock, MessageRole, NormalizedMessage},
};
use serde_json::Value;

use super::*;

fn message(text: &str) -> NormalizedMessage {
    NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(text.to_owned())],
        Value::Null,
    )
}

fn preview_envelope(key: &SessionKey, generation: u64, event: SessionEvent) -> AgentEnvelope {
    AgentEnvelope {
        session_id: key.session.clone(),
        generation,
        observation: AgentObservation::synthetic(),
        kind: AgentEvent::Session(event),
    }
}

#[test]
fn rejected_preview_growth_keeps_fifo_order_under_pressure() {
    let mut h = harness();
    let key = open_and_attach(&mut h, "preview-lane");
    let generation = h.worker.attached_generation(&key).unwrap();

    for index in 0..129 {
        let mut start = message(&format!("preview-{index}"));
        start.producer_message_id = Some(format!("producer-{index}"));
        h.trace
            .lock()
            .unwrap()
            .neutral_events
            .push(preview_envelope(
                &key,
                generation,
                SessionEvent::MessageStart { message: start },
            ));
    }
    h.drain_runtime();
    assert_eq!(
        h.worker.pending_preview_count(&key.session),
        1,
        "the rejected 129th preview is retained, not dropped"
    );

    let mut end = message("preview-127-final");
    end.producer_message_id = Some("producer-127".into());
    h.trace
        .lock()
        .unwrap()
        .neutral_events
        .push(preview_envelope(
            &key,
            generation,
            SessionEvent::MessageEnd { message: end },
        ));
    h.drain_runtime();
    assert_eq!(
        h.worker.pending_preview_count(&key.session),
        1,
        "the later End stays queued behind the refused original Start"
    );

    let retained: Vec<_> = h
        .worker
        .state
        .services
        .runtime
        .test_retained_events()
        .filter(|event| event.session_id == key.session)
        .map(|event| match &event.kind {
            AgentEvent::Session(SessionEvent::MessageStart { message }) => {
                ("start", message.producer_message_id.clone())
            }
            _ => ("other", None),
        })
        .collect();
    assert_eq!(
        retained,
        vec![("start", Some("producer-128".to_owned()))],
        "the original refused Start stays at the FIFO front"
    );
    assert!(
        h.trace.lock().unwrap().neutral_events.iter().any(|event| {
            event.session_id == key.session
                && matches!(
                    &event.kind,
                    AgentEvent::Session(SessionEvent::MessageEnd { message })
                        if message.producer_message_id.as_deref() == Some("producer-127")
                )
        }),
        "the later End is still pending at the adapter and did not overtake"
    );

    let snapshot = public_snapshot(&mut h, &key);
    let streaming_producer = snapshot
        .conversation
        .streaming
        .as_ref()
        .and_then(|draft| draft.message.as_ref())
        .and_then(|message| message.producer_message_id.as_deref());
    assert_eq!(
        streaming_producer,
        Some("producer-127"),
        "the End cannot overtake the refused Start or free its capacity"
    );
}

mod custody;
