//! Queue-owned borrowed admission: a rejected or panicking callback leaves the
//! runtime FIFO byte-exactly untouched, while admission uses the real resource
//! preview preflight and the real bounded producer/drain seam.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    time::Instant,
};

use octarium_agent_protocol::{AgentObservation, AgentResponse, ResponsePayload};
use octarium_domain::{
    SessionId, SessionSummary, StreamingMessage,
    session::{
        event::SessionEvent,
        message::{ContentBlock, MessageDelta, MessageRole, NormalizedMessage},
        projection::{ConversationSnapshot, PreviewUsage, StreamingBlock},
        provenance::TranscriptSnapshot,
    },
};
use serde_json::json;

use super::*;
use crate::resource::{EventRejection, RoutedEvent, SessionResource};

const MIB: usize = 1024 * 1024;

fn resource_summary(id: &SessionId) -> SessionSummary {
    SessionSummary {
        id: id.clone(),
        session_file: None,
        workspace_root: std::path::PathBuf::from("/workspace"),
        name: None,
        first_message: None,
        name_display: None,
        last_activity: 0,
        runtime_state: crate::domain::RuntimeState::Idle,
        unread_activity: false,
    }
}

fn resource(id: &SessionId) -> SessionResource {
    let mut resource = SessionResource::new(resource_summary(id));
    resource.attach_runtime(1).unwrap();
    resource
}

fn message(role: MessageRole, producer: &str, body: &str) -> NormalizedMessage {
    let mut message = NormalizedMessage::new(
        role,
        vec![ContentBlock::Text(body.into())],
        json!({"fixture":"queued-admission"}),
    );
    message.producer_message_id = Some(producer.into());
    message
}

fn envelope(id: &SessionId, kind: SessionEvent) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: id.clone(),
        generation: 1,
        kind: RuntimeEventKind::Session(kind),
    }
}

fn start(id: &SessionId, producer: &str, body: &str) -> RuntimeEvent {
    envelope(
        id,
        SessionEvent::MessageStart {
            message: message(MessageRole::Assistant, producer, body),
        },
    )
}

fn update(id: &SessionId, delta: &str) -> RuntimeEvent {
    envelope(
        id,
        SessionEvent::MessageUpdate {
            delta: MessageDelta::Text {
                index: 0,
                delta: delta.into(),
            },
        },
    )
}

fn sparse_end(id: &SessionId, index: usize, content: &str) -> RuntimeEvent {
    envelope(
        id,
        SessionEvent::MessageUpdate {
            delta: MessageDelta::TextEnd {
                index,
                content: content.into(),
            },
        },
    )
}

fn end(id: &SessionId, producer: &str, body: &str) -> RuntimeEvent {
    envelope(
        id,
        SessionEvent::MessageEnd {
            message: message(MessageRole::Assistant, producer, body),
        },
    )
}

fn end_with_sparse(id: &SessionId, producer: &str, body: &str, sparse: &str) -> RuntimeEvent {
    let mut message = NormalizedMessage::new(
        MessageRole::Assistant,
        vec![
            ContentBlock::Text(body.into()),
            ContentBlock::Text(String::new()),
            ContentBlock::Text(String::new()),
            ContentBlock::Text(sparse.into()),
        ],
        json!({"fixture":"queued-admission"}),
    );
    message.producer_message_id = Some(producer.into());
    envelope(id, SessionEvent::MessageEnd { message })
}

fn response(id: &SessionId) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: id.clone(),
        generation: 1,
        kind: RuntimeEventKind::Response(Box::new(AgentResponse {
            id: Some("rpc-queued-admission".into()),
            command: None,
            success: true,
            error: None,
            payload: ResponsePayload::Ack,
            selection_metadata: None,
            output: None,
        })),
    }
}

fn exit(id: &SessionId) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: id.clone(),
        generation: 1,
        kind: RuntimeEventKind::Exited { code: Some(0) },
    }
}

fn queue_event(tag: &str) -> RuntimeEvent {
    RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: SessionId::new("borrowed-fifo"),
        generation: 1,
        kind: RuntimeEventKind::Unknown {
            origin: tag.to_owned(),
            raw: json!({ "tag": tag }),
        },
    }
}

fn queued(h: &BoundedHarness) -> Vec<RuntimeEvent> {
    h.service.events.iter().cloned().collect()
}

fn full_payload() -> usize {
    (0..128)
        .map(|index| format!("body-{index}").len() + format!("sparse-{index}").len())
        .sum()
}

#[derive(Debug, PartialEq)]
struct ResourceState {
    summary: SessionSummary,
    conversation: ConversationSnapshot,
    transcript: TranscriptSnapshot,
    prompt_revision: u64,
    queue_revision: u64,
}

fn resource_state(resource: &SessionResource) -> ResourceState {
    ResourceState {
        summary: resource.summary().clone(),
        conversation: ConversationSnapshot::from(resource.conversation()),
        transcript: resource.transcript_revision().snapshot(),
        prompt_revision: resource.prompt_history_revision(),
        queue_revision: resource.queue_source_revision(),
    }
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

/// 128 total current plus suspended previews, each with an owned sparse slot 3.
fn full_resource(id: &SessionId) -> SessionResource {
    let mut resource = resource(id);
    for index in 0..128 {
        let started = start(id, &format!("p{index}"), &format!("body-{index}"));
        assert_eq!(
            resource.try_route_runtime_event(started).unwrap(),
            RoutedEvent::Applied
        );
        let sparse = sparse_end(id, 3, &format!("sparse-{index}"));
        assert_eq!(
            resource.try_route_runtime_event(sparse).unwrap(),
            RoutedEvent::Applied
        );
    }
    assert_eq!(
        resource.conversation().preview_usage(),
        PreviewUsage {
            previews: 128,
            payload_bytes: full_payload(),
        }
    );
    resource
}

#[test]
fn empty_rejected_and_panicking_take_preserve_the_original_fifo() {
    let mut h = BoundedHarness::new(None);
    let mut calls = 0;
    assert_eq!(
        h.service
            .try_take_event(|_: &RuntimeEvent| {
                calls += 1;
                Ok::<(), &'static str>(())
            })
            .unwrap(),
        None
    );
    assert_eq!(calls, 0, "empty queue never invokes admission");

    let a = queue_event("a");
    let b = queue_event("b");
    h.service.events.push_back(a.clone());
    h.service.events.push_back(b.clone());
    let before = queued(&h);

    let mut calls = 0;
    let declined = h.service.try_take_event(|event| {
        calls += 1;
        assert_eq!(event, &a);
        Err::<(), _>("declined")
    });
    assert_eq!(declined, Err("declined"));
    assert_eq!(calls, 1);
    assert_eq!(queued(&h), before);

    let panicked = catch_unwind(AssertUnwindSafe(|| {
        h.service.try_take_event(|event| -> Result<(), ()> {
            assert_eq!(event, &a);
            panic!("callback panic");
        })
    }));
    assert!(panicked.is_err());
    assert_eq!(queued(&h), before, "panic leaves the exact queue owned");

    let accepted = h
        .service
        .try_take_event(|event| {
            assert_eq!(event, &a);
            Ok::<(), ()>(())
        })
        .unwrap()
        .expect("accepted front");
    assert_eq!(accepted, a);
    assert_eq!(queued(&h).as_slice(), std::slice::from_ref(&b));
    assert_eq!(h.service.take_events(), [b]);
}

#[test]
fn count_pressure_keeps_the_whole_batch_and_retries_after_outside_release() {
    let id = SessionId::new("queued-count");
    let mut resource = full_resource(&id);
    let blocked = start(&id, "p128", "blocked-body");
    let tail_end = end(&id, "tail-end", "tail-body");
    let rpc = response(&id);
    let exited = exit(&id);
    let batch = vec![
        blocked.clone(),
        tail_end.clone(),
        rpc.clone(),
        exited.clone(),
    ];

    let mut h = BoundedHarness::new(Some(script(2, vec![status(batch.clone(), true)])));
    h.attach(&id.0);
    h.enable(4).unwrap();
    assert!(h.request());
    assert_eq!(h.run_jobs(), 1);
    assert_eq!(h.claim(), Some(false));
    assert_eq!(h.drain().processed, 4);
    assert_eq!(queued(&h), batch);

    let service_before = snapshot(&h);
    let resource_before = resource_state(&resource);
    let expected = PreviewUsage {
        previews: 129,
        payload_bytes: full_payload() + "blocked-body".len(),
    };
    assert_eq!(
        resource
            .try_route_runtime_event(blocked.clone())
            .unwrap_err()
            .required,
        expected,
        "legacy route agrees with the borrowed preflight"
    );
    assert_eq!(resource_state(&resource), resource_before);

    let mut calls = 0;
    let required = h
        .service
        .try_take_event(|event| {
            calls += 1;
            resource.check_runtime_event_admission(event)
        })
        .unwrap_err();
    assert_eq!(calls, 1);
    assert_eq!(required, expected);
    assert_eq!(queued(&h), batch, "front and suffix stay exact");
    assert_eq!(snapshot(&h), service_before);
    assert_eq!(resource_state(&resource), resource_before);

    let repeated = h
        .service
        .try_take_event(|event| resource.check_runtime_event_admission(event))
        .unwrap_err();
    assert_eq!(
        repeated, required,
        "decline is repeatable without byte loss"
    );
    assert_eq!(queued(&h), batch);

    // Controlled prerequisite only: capacity is freed outside this queue by a
    // known End applied directly to the resource. This is not a FIFO bypass,
    // canonical release or production control path.
    let released = end_with_sparse(&id, "p127", "body-127", "sparse-127");
    assert_eq!(
        resource.try_route_runtime_event(released).unwrap(),
        RoutedEvent::Applied
    );
    assert_eq!(resource.conversation().preview_usage().previews, 127);
    let after_release = resource_state(&resource);
    assert_eq!(resource.check_runtime_event_admission(&blocked), Ok(()));
    assert_eq!(
        resource_state(&resource),
        after_release,
        "checking alone leaves state unchanged"
    );

    let taken = h
        .service
        .try_take_event(|event| resource.check_runtime_event_admission(event))
        .unwrap()
        .expect("admitted front");
    assert_eq!(taken, blocked);
    assert_eq!(queued(&h), [tail_end.clone(), rpc.clone(), exited.clone()]);
    let delivered = match h.service.route_event(taken) {
        RoutedExecutionEvent::Delivered(event) => *event,
        other => panic!("attached generation must deliver, got {other:?}"),
    };
    assert_eq!(
        resource.try_route_runtime_event(delivered).unwrap(),
        RoutedEvent::Applied
    );
    assert_eq!(resource.conversation().preview_usage().previews, 128);
    let applied = ConversationSnapshot::from(resource.conversation());
    assert_eq!(
        text(applied.streaming.as_ref().unwrap()).as_deref(),
        Some("blocked-body")
    );
    assert_eq!(
        text_at(&applied.suspended_streams[0], 3).as_deref(),
        Some("sparse-0"),
        "old sparse owner metadata survives the retry"
    );

    for expected in [tail_end, rpc, exited] {
        let event = h
            .service
            .try_take_event(|_| Ok::<(), ()>(()))
            .unwrap()
            .expect("suffix event");
        assert_eq!(event, expected);
        resource.route_runtime_event(event);
    }
    assert!(h.service.events.is_empty());
}

#[test]
fn byte_pressure_and_front_non_growth_control_leave_state_exact() {
    let id = SessionId::new("queued-bytes");
    let mut resource = resource(&id);
    let body = "a".repeat(8 * MIB);
    assert_eq!(
        resource
            .try_route_runtime_event(start(&id, "p0", &body))
            .unwrap(),
        RoutedEvent::Applied
    );
    assert_eq!(
        resource.conversation().preview_usage(),
        PreviewUsage {
            previews: 1,
            payload_bytes: 8 * MIB,
        }
    );

    let growth = update(&id, "+");
    let mut h = BoundedHarness::new(None);
    h.service.events.push_back(growth.clone());
    let before = resource_state(&resource);
    let required = h
        .service
        .try_take_event(|event| resource.check_runtime_event_admission(event))
        .unwrap_err();
    assert_eq!(
        required,
        PreviewUsage {
            previews: 1,
            payload_bytes: 8 * MIB + 1,
        }
    );
    assert_eq!(queued(&h), [growth], "exact UTF8 input remains queued");
    assert_eq!(
        resource_state(&resource),
        before,
        "no partial delta or stamp"
    );

    // The non-growth control is admitted only as the actual front; the blocked
    // growth above is never skipped to find it.
    let ended = end(&id, "p0", &body);
    let mut h = BoundedHarness::new(None);
    h.service.events.push_back(ended.clone());
    let taken = h
        .service
        .try_take_event(|event| resource.check_runtime_event_admission(event))
        .unwrap()
        .expect("front non-growth event");
    assert_eq!(taken, ended);
    assert!(h.service.events.is_empty());
}

#[test]
fn stale_foreign_and_closed_heads_pass_preflight_and_keep_normal_rejections() {
    let id = SessionId::new("queued-invalid");
    let mut resource = full_resource(&id);

    let stale = RuntimeEvent {
        observation: AgentObservation::synthetic(),
        session_id: id.clone(),
        generation: 2,
        kind: RuntimeEventKind::Session(SessionEvent::MessageStart {
            message: message(MessageRole::Assistant, "stale", "would-grow"),
        }),
    };
    assert_eq!(resource.check_runtime_event_admission(&stale), Ok(()));
    assert_eq!(
        resource.route_runtime_event(stale),
        RoutedEvent::Rejected(EventRejection::StaleGeneration)
    );

    let foreign = start(&SessionId::new("other-session"), "foreign", "would-grow");
    assert_eq!(resource.check_runtime_event_admission(&foreign), Ok(()));
    assert_eq!(
        resource.route_runtime_event(foreign),
        RoutedEvent::Rejected(EventRejection::ForeignSession)
    );

    let closed_id = SessionId::new("queued-closed");
    let mut closed = SessionResource::new(resource_summary(&closed_id));
    assert!(matches!(
        closed.request_close(Instant::now()),
        crate::resource::CloseRequest::ReleaseImmediately
    ));
    assert!(closed.is_disposed());
    let closed_head = start(&closed_id, "closed", &"x".repeat(8 * MIB + 1));
    assert_eq!(closed.check_runtime_event_admission(&closed_head), Ok(()));
    assert_eq!(
        closed.route_runtime_event(closed_head),
        RoutedEvent::Rejected(EventRejection::Disposed)
    );
}

#[test]
fn blocked_head_does_not_prevent_a_real_start_acknowledgement_or_gates() {
    let id = SessionId::new("queued-ack");
    let resource = full_resource(&id);
    let blocked = start(&id, "p128", "blocked-body");
    let tail = end(&id, "tail", "tail-body");
    let mut h = BoundedHarness::new(None);
    h.attach(&id.0);
    h.service.events.push_back(blocked);
    h.service.events.push_back(tail);
    assert!(
        h.service
            .try_take_event(|event| resource.check_runtime_event_admission(event))
            .is_err()
    );
    let before = queued(&h);
    h.service.sessions.get_mut(&id).unwrap().host.start_token = Some(41);
    deliver_start_ack(&mut h, &id, 41, Err("late failure".to_owned()));
    assert_eq!(h.service.sessions[&id].host.start_token, None);
    assert_eq!(
        h.service.last_feedback(&id),
        Some(&ExecutionFeedback::StartFailed("late failure".to_owned()))
    );
    assert_eq!(queued(&h), before);
    assert_eq!(h.legacy_polls.load(Ordering::SeqCst), 0);
    assert!(
        !h.service.request_poll(),
        "retained events suppress a new poll"
    );
    assert!(h.jobs.lock().unwrap().is_empty());
    // A failed start ack clears the generation, so the idle-release lease gate
    // is not applicable; the retained event still blocks retirement and the
    // consumer drain.
    assert!(h.service.lease(&id).is_none());
    assert!(!h.service.retirement_ready().unwrap());
    assert!(h.service.queue_drain_accounting_guard().is_none());
}

#[test]
fn queued_currentness_matches_empty_current_stale_and_quarantined_fronts() {
    let mut h = BoundedHarness::new(None);
    assert_eq!(h.service.queued_event_is_current(), None);

    let id = h.attach("queued-currentness");
    let current = start(&id, "p0", "current-body");
    h.service.events.push_back(current.clone());
    assert_eq!(h.service.queued_event_is_current(), Some(true));
    assert_eq!(queued(&h).as_slice(), std::slice::from_ref(&current));

    let mut stale = start(&id, "p1", "stale-body");
    stale.generation = 2;
    h.service.events.clear();
    h.service.events.push_back(stale.clone());
    assert_eq!(h.service.queued_event_is_current(), Some(false));
    assert_eq!(queued(&h), [stale], "a query never takes the front");

    h.service.events.clear();
    h.service.events.push_back(current.clone());
    h.service
        .sessions
        .get_mut(&id)
        .expect("attached")
        .host
        .quarantined = Some(1);
    assert_eq!(h.service.queued_event_is_current(), Some(false));
    assert_eq!(queued(&h), [current]);
}
