use octarium_protocol::{ChunkFrame, deserialize};
use octarium_wire::lifecycle::{WireResync, WireSubscriptionEvent};

use super::*;

fn event(revision: u64) -> SubscriptionFrame {
    SubscriptionFrame::Event(WireSubscriptionEvent {
        subscription: 1,
        revision,
        event: octarium_wire::lifecycle::WireSubscriptionEventBody::Diagnostic {
            resource: octarium_wire::ids::WireResourceKey::Backend {
                backend: octarium_wire::ids::WireBackendId {
                    value: "test".to_owned(),
                },
            },
            error: octarium_wire::error::WireBackendError::invalid(format!("revision {revision}")),
        },
    })
}

struct CapturedFrames(Arc<Mutex<Vec<Vec<u8>>>>);

impl Transport for CapturedFrames {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        self.0
            .lock()
            .expect("captured frames mutex poisoned")
            .push(frame.to_vec());
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        Err(TransportError::Closed)
    }
}

#[test]
fn a_full_subscription_queue_emits_an_honest_resync_barrier_before_new_events() {
    let queue = SubscriptionQueue::new(1);
    for revision in 1..=MAX_SUBSCRIPTION_EVENTS as u64 {
        queue.push(event(revision));
    }
    queue.push(event(MAX_SUBSCRIPTION_EVENTS as u64 + 1));

    match queue.pop() {
        Some(SubscriptionFrame::Resync(resync)) => {
            assert_eq!(resync.revision, MAX_SUBSCRIPTION_EVENTS as u64 + 1);
            assert_ne!(resync.revision, 0);
        }
        other => panic!("expected the overflow resync barrier, got {other:?}"),
    }
    queue.push(event(MAX_SUBSCRIPTION_EVENTS as u64 + 2));
    match queue.pop() {
        Some(SubscriptionFrame::Event(event)) => {
            assert_eq!(event.revision, MAX_SUBSCRIPTION_EVENTS as u64 + 2);
        }
        other => panic!("expected the event after the barrier, got {other:?}"),
    }
    assert!(queue.pop().is_none(), "obsolete events must be discarded");
}

#[test]
fn a_server_resync_discards_obsolete_queued_events() {
    let queue = SubscriptionQueue::new(1);
    queue.push(event(2));
    queue.push(SubscriptionFrame::Resync(WireResync {
        subscription: 1,
        revision: 5,
        reason: "test barrier".to_owned(),
    }));
    queue.push(event(5));
    queue.push(event(6));

    match queue.pop() {
        Some(SubscriptionFrame::Resync(resync)) => assert_eq!(resync.revision, 5),
        other => panic!("expected the resync barrier, got {other:?}"),
    }
    match queue.pop() {
        Some(SubscriptionFrame::Event(event)) => assert_eq!(event.revision, 6),
        other => panic!("expected only the event after the barrier, got {other:?}"),
    }
    assert!(queue.pop().is_none());
}

#[test]
fn a_closed_subscription_cannot_be_revived_by_late_events_or_resync() {
    let queue = SubscriptionQueue::new(1);
    queue.push(SubscriptionFrame::Closed("connection ended".into()));
    queue.push(event(2));
    queue.push(SubscriptionFrame::Resync(WireResync {
        subscription: 1,
        revision: 3,
        reason: "late barrier".into(),
    }));
    assert!(matches!(queue.pop(), Some(SubscriptionFrame::Closed(_))));
    assert!(
        queue.pop().is_none(),
        "closure is terminal, including after dequeue"
    );
    queue.push(event(4));
    assert!(queue.pop().is_none());
}

#[test]
fn repeated_resync_barriers_stay_bounded_and_retain_the_newest_revision() {
    let queue = SubscriptionQueue::new(1);
    for revision in 1..=MAX_SUBSCRIPTION_EVENTS as u64 * 2 {
        queue.push(SubscriptionFrame::Resync(WireResync {
            subscription: 1,
            revision,
            reason: "new barrier".into(),
        }));
    }
    match queue.pop() {
        Some(SubscriptionFrame::Resync(resync)) => {
            assert_eq!(resync.revision, MAX_SUBSCRIPTION_EVENTS as u64 * 2);
        }
        other => panic!("expected the newest barrier, got {other:?}"),
    }
    assert!(
        queue.pop().is_none(),
        "barriers must not grow without bound"
    );
}

#[test]
fn an_oversized_request_round_trips_through_chunk_frames() {
    let limits = octarium_protocol::Limits::default();
    let request = OperationRequest::new(
        RequestId::new("backend", octarium_protocol::Epoch(1), 7),
        OperationName::new(octarium_wire::catalog::OPERATION_QUERY).expect("a valid operation"),
    )
    .with_arguments(serde_json::json!({ "text": "x".repeat(1_100_000) }));
    let frames = request_frames(&request, &limits).expect("the chunked request frames");
    assert!(frames.len() > 1, "the request must span several chunks");
    let mut assembler =
        octarium_protocol::ChunkAssembler::new(1, octarium_protocol::CHUNK_REASSEMBLY_TIMEOUT);
    let mut reassembled = None;
    for frame in frames {
        let (header, payload) =
            octarium_protocol::decode_payload(&frame, &limits).expect("a chunk frame");
        assert_eq!(header.kind, FrameKind::Chunk);
        let chunk: octarium_protocol::ChunkFrame =
            octarium_protocol::decode_chunk(payload, &limits).expect("a chunk payload");
        assert_eq!(chunk.target, ChunkTarget::Request(request.id.clone()));
        if let Some(done) = assembler
            .push(chunk, std::time::Instant::now())
            .expect("a valid chunk")
        {
            reassembled = Some(done.bytes);
        }
    }
    let bytes = reassembled.expect("the completed upload");
    let decoded: OperationRequest =
        octarium_protocol::deserialize(&bytes).expect("the reassembled request");
    assert_eq!(decoded, request);
}

#[test]
fn request_chunking_respects_a_smaller_negotiated_object_limit() {
    let limits = octarium_protocol::Limits {
        max_chunked_bytes: 1 << 20,
        ..Default::default()
    };
    let request = OperationRequest::new(
        RequestId::new("backend", octarium_protocol::Epoch(1), 7),
        OperationName::new(octarium_wire::catalog::OPERATION_QUERY).expect("a valid operation"),
    )
    .with_arguments(serde_json::json!({ "text": "x".repeat(1_100_000) }));
    assert!(matches!(
        request_frames(&request, &limits),
        Err(RemoteError::Oversized { limit }) if limit == 1 << 20
    ));
}

fn test_client(writer: impl Transport + 'static) -> RemoteClient {
    test_client_with_cancel(writer, CapturedFrames(Arc::default()))
}

fn test_client_with_cancel(
    writer: impl Transport + 'static,
    cancel: impl Transport + 'static,
) -> RemoteClient {
    let session = octarium_transport::Session {
        server: ServerIdentity {
            backend_id: "capture".to_owned(),
            epoch: octarium_protocol::Epoch(1),
            hostname: None,
        },
        limits: octarium_protocol::Limits::default(),
        wire_schema: octarium_wire::WIRE_SCHEMA_VERSION,
    };
    RemoteClient {
        writer: Mutex::new(Box::new(writer)),
        cancel: Arc::new(Mutex::new(Box::new(cancel))),
        heartbeat: Arc::new(Mutex::new(heartbeat::Heartbeat::new(Instant::now()))),
        output_connector: None,
        output_sequence: Mutex::new(0),
        session,
        request_counter: RequestCounter::default(),
        next_subscription: AtomicU64::new(0),
        control_lane: Arc::new(ControlLane::default()),
    }
}

#[test]
fn disconnect_does_not_wait_for_the_writer_lock() {
    let client = Arc::new(test_client(CapturedFrames(Arc::default())));
    let writer = client.writer.lock().unwrap();
    let (done, result) = mpsc::channel();
    let other = client.clone();
    let disconnect = thread::spawn(move || {
        other.disconnect("cancel independently of blocked writes");
        done.send(()).unwrap();
    });
    result
        .recv_timeout(Duration::from_secs(1))
        .expect("disconnect must not acquire the writer lock");
    drop(writer);
    disconnect.join().unwrap();
    assert!(client.closed_reason().is_some());
}

mod control_turn;

#[test]
fn send_without_wait_chunks_a_large_supported_request() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let client = test_client(CapturedFrames(frames.clone()));
    let text = "x".repeat(1_100_000);
    client
        .send_without_wait(
            octarium_wire::catalog::OPERATION_QUERY,
            serde_json::json!({ "text": text.clone() }),
        )
        .expect("the supported large send entry");

    let frames = frames.lock().expect("captured frames mutex poisoned");
    assert!(frames.len() > 1, "the request must span several chunks");
    let mut assembler =
        octarium_protocol::ChunkAssembler::new(1, octarium_protocol::CHUNK_REASSEMBLY_TIMEOUT);
    let mut reassembled = None;
    for frame in frames.iter() {
        let (header, payload) =
            octarium_protocol::decode_payload(frame, &octarium_protocol::Limits::default())
                .expect("a chunk frame");
        assert_eq!(header.kind, FrameKind::Chunk);
        let chunk: ChunkFrame =
            octarium_protocol::decode_chunk(payload, &octarium_protocol::Limits::default())
                .expect("a chunk payload");
        assert!(matches!(chunk.target, ChunkTarget::Request(_)));
        if let Some(done) = assembler
            .push(chunk, Instant::now())
            .expect("a valid chunk")
        {
            reassembled = Some(done.bytes);
        }
    }
    let request: OperationRequest =
        deserialize(&reassembled.expect("the completed send_without_wait upload"))
            .expect("the reassembled request");
    assert_eq!(
        request.name.as_str(),
        octarium_wire::catalog::OPERATION_QUERY
    );
    assert_eq!(
        request.arguments["text"].as_str().expect("the echoed text"),
        text
    );
}

#[derive(Clone)]
struct PartialWriteFailure {
    attempts: Arc<AtomicU64>,
    shutdowns: Arc<AtomicU64>,
}

impl Transport for PartialWriteFailure {
    fn send(&mut self, _frame: &[u8]) -> Result<(), TransportError> {
        // A failed send may have written any prefix of this frame. It is not
        // safe to send another request, even if the next send might succeed.
        self.attempts.fetch_add(1, Ordering::Relaxed);
        Err(TransportError::Timeout)
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        Err(TransportError::Closed)
    }

    fn shutdown(&mut self) -> Result<(), TransportError> {
        self.shutdowns.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

fn assert_write_failure_is_terminal(wait: bool) {
    let attempts = Arc::new(AtomicU64::new(0));
    let shutdowns = Arc::new(AtomicU64::new(0));
    let failure = PartialWriteFailure {
        attempts: attempts.clone(),
        shutdowns: shutdowns.clone(),
    };
    let client = test_client_with_cancel(failure.clone(), failure);
    let other = RequestId::new("capture", octarium_protocol::Epoch(1), 500);
    let receiver = client
        .control_lane
        .inbox
        .register(other, None, false)
        .unwrap();
    let subscription = client.control_lane.inbox.subscribe(1);
    let result = if wait {
        client
            .call_value(
                octarium_wire::catalog::OPERATION_QUERY,
                serde_json::json!({}),
            )
            .map(|_| ())
    } else {
        client.send_without_wait(
            octarium_wire::catalog::OPERATION_QUERY,
            serde_json::json!({}),
        )
    };
    assert!(matches!(
        result,
        Err(RemoteError::Transport(TransportError::Timeout))
    ));
    assert_eq!(
        client
            .invalidation()
            .expect("write failure invalidates the lane")
            .reason,
        InvalidationReason::Transport
    );
    assert!(shutdowns.load(Ordering::Relaxed) > 0);
    assert!(matches!(
        receiver.wait(Duration::from_millis(100)).unwrap(),
        Reply::Result(OperationResult {
            outcome: Outcome::Unknown { .. },
            ..
        })
    ));
    assert!(matches!(
        subscription.pop(),
        Some(SubscriptionFrame::Closed(_))
    ));
    assert!(matches!(
        receiver.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));
    assert!(matches!(
        client.send_without_wait(
            octarium_wire::catalog::OPERATION_QUERY,
            serde_json::json!({})
        ),
        Err(RemoteError::Closed(_))
    ));
    assert_eq!(
        attempts.load(Ordering::Relaxed),
        1,
        "never reuse the partially written lane"
    );
}

#[test]
fn a_failed_request_write_closes_the_lane_and_original_waiters() {
    assert_write_failure_is_terminal(true);
}

#[test]
fn a_failed_untracked_write_closes_the_lane_and_original_waiters() {
    assert_write_failure_is_terminal(false);
}

#[test]
fn terminal_output_wakes_see_all_inboxes_revoked_and_original_outcomes_settled() {
    use crate::ipc::pty::output::fixture::OutputFixture;
    let client = test_client(CapturedFrames(Arc::new(Mutex::new(Vec::new()))));
    let keys: Vec<_> = ["one", "two"]
        .into_iter()
        .map(|name| octarium_api::WorkspaceKey {
            backend: octarium_api::BackendId::parse("capture").unwrap(),
            workspace: octarium_domain::workspace::WorkspaceId::parse(name).unwrap(),
        })
        .collect();
    for key in &keys {
        client.control_lane.output_scopes.acquired(key.clone());
    }
    let scopes: Vec<_> = keys
        .iter()
        .map(|key| client.control_lane.output_scopes.scope(key))
        .collect();
    let fixtures = vec![
        OutputFixture::new(&scopes[0]),
        OutputFixture::new(&scopes[0]),
        OutputFixture::new(&scopes[1]),
    ];
    let original = RequestId::new("capture", octarium_protocol::Epoch(1), 99);
    let receiver = client
        .control_lane
        .inbox
        .register(original, None, false)
        .unwrap();
    let receiver = Arc::new(Mutex::new(receiver));
    let wakes = Arc::new(AtomicU64::new(0));
    for fixture in &fixtures {
        // Weak fixtures avoid making the wake itself retain its own inbox.
        let checks: Vec<_> = fixtures.iter().map(OutputFixture::downgrade).collect();
        let receiver = receiver.clone();
        let wakes = wakes.clone();
        fixture.wake(Arc::new(move || {
            if wakes.fetch_add(1, Ordering::Relaxed) == 0 {
                assert!(matches!(
                    receiver
                        .lock()
                        .unwrap()
                        .try_recv()
                        .expect("pending Unknown before output wake"),
                    Reply::Result(OperationResult {
                        outcome: Outcome::Unknown { .. },
                        ..
                    })
                ));
            }
            for check in &checks {
                check.assert_revoked();
            }
        }));
    }
    client.disconnect("fixture failure");
    assert_eq!(wakes.load(Ordering::Relaxed), 3);
}

#[test]
fn unknown_wire_error_codes_are_protocol_incompatibility() {
    let error = operation_error(ErrorBody::new("future_error", "new daemon"));
    assert_eq!(error.code, ErrorCode::SynchronizationFailed);
    assert!(error.detail.contains("future_error"));
}

#[test]
fn a_followup_eof_does_not_replace_the_original_invalidation() {
    let client = test_client(CapturedFrames(Arc::new(Mutex::new(Vec::new()))));
    let first = Invalidation {
        reason: InvalidationReason::StaleEpoch,
        error_code: Some(ErrorCode::StaleService),
        detail: "epoch refused".into(),
    };
    client.control_lane.record_first_failure(first.clone());
    client.control_lane.invalidate(Invalidation {
        reason: InvalidationReason::EndOfStream,
        error_code: None,
        detail: "followup EOF".into(),
    });
    assert_eq!(client.invalidation(), Some(first.clone()));
    assert_eq!(client.closed_reason(), Some(first.detail));
}

#[test]
fn a_stale_epoch_refusal_cancels_the_native_lane_without_waiting_for_eof() {
    let shutdowns = Arc::new(AtomicU64::new(0));
    let frames = Arc::new(Mutex::new(Vec::new()));
    let client = Arc::new(test_client_with_cancel(
        CapturedFrames(frames.clone()),
        PartialWriteFailure {
            attempts: Arc::default(),
            shutdowns: shutdowns.clone(),
        },
    ));
    let caller = client.clone();
    let request = thread::spawn(move || {
        caller.call_value(
            octarium_wire::catalog::OPERATION_QUERY,
            serde_json::json!({}),
        )
    });
    let until = Instant::now() + Duration::from_secs(1);
    let id = loop {
        if let Some(frame) = frames.lock().unwrap().first() {
            let (_, bytes) =
                octarium_protocol::decode_payload(frame, &client.session.limits).unwrap();
            break octarium_protocol::deserialize::<OperationRequest>(bytes)
                .unwrap()
                .id;
        }
        assert!(Instant::now() < until, "request was not written");
        thread::sleep(Duration::from_millis(1));
    };
    client.control_lane.inbox.deliver_result(OperationResult {
        id,
        outcome: Outcome::Failed {
            error: ErrorBody::new("stale_epoch", "restarted"),
        },
    });
    assert!(matches!(
        request.join().unwrap(),
        Err(RemoteError::Closed(_))
    ));
    assert_eq!(
        client.invalidation().unwrap().reason,
        InvalidationReason::StaleEpoch
    );
    assert!(shutdowns.load(Ordering::Relaxed) > 0);
    assert_eq!(
        frames.lock().unwrap().len(),
        1,
        "never replay the original request"
    );
}

#[test]
fn a_stale_epoch_wire_code_maps_to_the_typed_stale_service_error() {
    let error = operation_error(ErrorBody::new("stale_epoch", "restarted"));
    assert_eq!(error.code, ErrorCode::StaleService);
}
