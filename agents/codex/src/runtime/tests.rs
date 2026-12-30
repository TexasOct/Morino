use std::sync::{Arc, Mutex};

use morino_agent_protocol::{
    AgentDiagnostic, AgentEnvelope, AgentEvent, AgentResponse, ResponsePayload, SessionOperation,
    observation::ObservationProducer,
};
use morino_domain::{
    SessionId,
    session::{
        event::SessionEvent,
        history::{EntryMeta, HistoryBatch, SessionEntry, SessionEntryKind},
        message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
        permission::{PermissionOption, PermissionOptionKind, PermissionRequest},
    },
};
use serde_json::json;

use super::{EVENT_BYTES, EVENT_CAPACITY, Emitter, Sink, estimate_event_bytes};

fn sink() -> Arc<Sink> {
    Arc::new(Sink {
        queue: Default::default(),
        wake: Mutex::new(None),
    })
}

fn envelope(kind: AgentEvent) -> AgentEnvelope {
    AgentEnvelope {
        session_id: SessionId::new("test-codex-session"),
        generation: 1,
        observation: ObservationProducer::default().observe(
            morino_agent_protocol::observation::ObservationOrigin::Output,
        ),
        kind,
    }
}

fn diagnostic(label: &str) -> AgentEvent {
    AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
        code: "codex_log".into(),
        detail: label.into(),
    })
}

fn delta(text: &str) -> AgentEvent {
    AgentEvent::Session(SessionEvent::MessageUpdate {
        delta: MessageDelta::Text {
            index: 0,
            delta: text.into(),
        },
    })
}

fn permission(id: &str) -> AgentEvent {
    AgentEvent::PermissionRequested(PermissionRequest::new(
        id.into(),
        "bash".into(),
        "Run command".into(),
        vec![PermissionOption::new(
            "allow".into(),
            "Allow".into(),
            PermissionOptionKind::AllowOnce,
        )],
    ))
}

fn large_history_response(payload_len: usize) -> AgentEvent {
    let huge_text = "h".repeat(payload_len);
    let message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![ContentBlock::Text(huge_text)],
        json!({}),
    );
    let entry = SessionEntry {
        meta: EntryMeta::new(Some("entry-1".into()), None, None, json!({})),
        kind: SessionEntryKind::Message(message),
    };
    AgentEvent::Response(Box::new(AgentResponse {
        id: Some("hist-1".into()),
        command: Some(SessionOperation::ReadHistory),
        success: true,
        error: None,
        payload: ResponsePayload::History(Some(HistoryBatch {
            entries: vec![entry],
            leaf_id: Some("entry-1".into()),
            usage: None,
            hooks: vec![],
            hook_retention: None,
        })),
        selection_metadata: None,
        output: None,
    }))
}

#[test]
fn large_reserved_history_response_evicts_old_logs_and_is_never_corrupted() {
    let sink = sink();
    for i in 0..8 {
        assert!(sink.push(envelope(diagnostic(&format!("old-{i}"))), false));
    }
    assert!(sink.reserve(1));

    let response = large_history_response(EVENT_BYTES + 1024);
    assert_eq!(estimate_event_bytes(&response), EVENT_BYTES);
    assert!(sink.push(envelope(response), true));

    let drained: Vec<_> = sink
        .queue
        .lock()
        .unwrap()
        .events
        .drain(..)
        .map(|entry| entry.envelope)
        .collect();
    assert_eq!(
        drained.len(),
        1,
        "all older droppable logs should be evicted to make room for the oversized reserved response"
    );
    match &drained[0].kind {
        AgentEvent::Response(resp) => {
            assert!(resp.success);
            assert!(resp.error.is_none());
            match &resp.payload {
                ResponsePayload::History(Some(batch)) => {
                    assert_eq!(batch.entries.len(), 1);
                    assert_eq!(batch.leaf_id.as_deref(), Some("entry-1"));
                }
                other => panic!("expected intact History payload, got {other:?}"),
            }
        }
        other => panic!("expected Response, got {other:?}"),
    }
}

#[test]
fn non_reserved_overflow_evicts_oldest_ephemeral_logs_and_preserves_critical_events() {
    let sink = sink();
    assert!(sink.push(envelope(permission("perm-1")), false));
    assert!(sink.push(envelope(AgentEvent::Session(SessionEvent::TurnEnd {
        raw: json!({"turnId": "t-1"}),
    })), false));
    for i in 0..(EVENT_CAPACITY + 200) {
        assert!(
            sink.push(envelope(delta(&format!("d-{i}"))), false),
            "non-reserved push must never fail on overflow"
        );
    }
    assert!(sink.push(envelope(AgentEvent::Exited { code: Some(0) }), false));

    let queue = sink.queue.lock().unwrap();
    assert!(
        queue.events.len() <= EVENT_CAPACITY,
        "queue exceeded EVENT_CAPACITY: {}",
        queue.events.len()
    );
    assert!(
        queue
            .events
            .iter()
            .any(|e| matches!(&e.envelope.kind, AgentEvent::PermissionRequested(p) if p.id == "perm-1")),
        "permission request must never be evicted"
    );
    assert!(
        queue
            .events
            .iter()
            .any(|e| matches!(&e.envelope.kind, AgentEvent::Session(SessionEvent::TurnEnd { .. }))),
        "turn end must never be evicted"
    );
    assert!(
        queue
            .events
            .iter()
            .any(|e| matches!(&e.envelope.kind, AgentEvent::Exited { code: Some(0) })),
        "exit event must survive overflow"
    );
}

#[test]
fn reserve_evicts_droppable_logs_and_is_not_blocked_by_large_reserved_response() {
    let sink = sink();
    for i in 0..EVENT_CAPACITY {
        assert!(sink.push(envelope(diagnostic(&format!("log-{i}"))), false));
    }
    assert!(
        sink.reserve(1),
        "reserve must evict old droppable logs instead of failing with backpressure"
    );
    assert!(sink.push(envelope(large_history_response(EVENT_BYTES + 1024)), true));
    assert!(
        sink.reserve(1),
        "a large already-enqueued reserved History response must not block subsequent reserve(1)"
    );
    sink.release(1);
}

#[cfg(unix)]
#[test]
fn buffered_emitter_evicts_old_startup_logs_instead_of_failing() {
    let emitter = Emitter::buffered(
        SessionId::new("buffered-session"),
        ObservationProducer::default(),
    );
    assert!(emitter.event(AgentEvent::Session(SessionEvent::TurnStart)));
    for i in 0..(EVENT_CAPACITY + 100) {
        assert!(
            emitter.event(diagnostic(&format!("startup-{i}"))),
            "buffered emitter must evict old startup logs instead of failing"
        );
    }
    let sink = sink();
    emitter.install(sink.clone(), 7).unwrap();
    let queue = sink.queue.lock().unwrap();
    assert!(
        queue.events.len() <= EVENT_CAPACITY,
        "installed queue exceeded EVENT_CAPACITY: {}",
        queue.events.len()
    );
    assert!(
        queue
            .events
            .iter()
            .any(|e| matches!(&e.envelope.kind, AgentEvent::Session(SessionEvent::TurnStart))),
        "critical TurnStart must survive startup log eviction"
    );
    assert!(
        queue
            .events
            .iter()
            .all(|e| e.envelope.generation == 7),
        "installed events must carry the live generation"
    );
}
