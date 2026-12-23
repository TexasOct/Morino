use std::collections::BTreeMap;

use octarium_wire::{
    catalog::WireRegistrySnapshot,
    ids::{WireBackendId, WireServiceId, WireWorkspaceKey},
    lifecycle::{WireSubscribeReply, WireSubscribeResult, WireSubscriptionSnapshot},
};

use super::*;

fn snapshot_reply() -> WireSubscribeReply {
    WireSubscribeReply {
        subscription: 9,
        result: WireSubscribeResult::Snapshot {
            snapshot: Box::new(WireSubscriptionSnapshot {
                subscription: 9,
                workspace: WireWorkspaceKey {
                    backend: "test".into(),
                    workspace: "test".into(),
                },
                service: WireServiceId {
                    backend: WireBackendId {
                        value: "test".into(),
                    },
                    epoch: u128::MAX,
                },
                revision: 3,
                registry: WireRegistrySnapshot {
                    version: None,
                    archived_projects: vec![],
                    host_name: None,
                    workspace_naming: Default::default(),
                    projects: Vec::new(),
                    workspaces: Vec::new(),
                },
                terminal_agents: Vec::new(),
                queue_recoveries: Vec::new(),
                sessions: Vec::new(),
            }),
        },
    }
}

fn roundtrip<T: Serialize>(body: T, chunked: bool) {
    let id = RequestId::new("test", Epoch(u128::MAX), 1);
    let expected = OperationResult::new(id.clone(), outcome::completed(&body));
    let (writer, receiver) = writer(Limits::default());
    let reader = receive_payload(
        &writer,
        receiver,
        FrameKind::Result,
        ChunkTarget::Result(id.clone()),
    );
    assert!(writer.deliver_completed(id, body));
    let (bytes, was_chunked) = reader.join().expect("reader");
    let received: OperationResult = deserialize(&bytes).expect("the public result envelope");
    assert_eq!(received, expected, "object-key order is not wire meaning");
    assert_eq!(was_chunked, chunked);
    assert_eq!(writer.queued_bytes(), 0);
    assert!(!writer.is_closed());
}

#[test]
fn bootstrap_and_chunked_typed_replies_decode_as_ordinary_completed_results() {
    roundtrip(snapshot_reply(), false);
    for length in [16, MAX_CONTROL_FRAME as usize + 1] {
        let body = (
            snapshot_reply(),
            BTreeMap::from([
                (2_usize, json!({ "text": "x".repeat(length) })),
                (
                    10_usize,
                    json!({ "nested": [true, null, "escaped\n\"\\雪"] }),
                ),
            ]),
        );
        roundtrip(body, length > MAX_CONTROL_FRAME as usize);
    }
}

struct QueuePayload {
    dropped: Arc<AtomicBool>,
    calls: Arc<AtomicUsize>,
    text: String,
}

impl Serialize for QueuePayload {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.text.serialize(serializer)
    }
}

impl Drop for QueuePayload {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

#[test]
fn typed_replies_serialize_once_and_drop_the_dto_before_a_queue_wait() {
    for length in [16, MAX_CONTROL_FRAME as usize + 1] {
        let (writer, receiver) = writer(Limits::default());
        writer.try_send_raw(Vec::new()).expect("fill the only slot");
        let dropped = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let reader_dropped = dropped.clone();
        let reader_writer = writer.clone();
        let id = RequestId::new("test", Epoch(1), 1);
        let target = ChunkTarget::Result(id.clone());
        let reader = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !reader_dropped.load(Ordering::Acquire) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
            assert!(
                reader_dropped.load(Ordering::Acquire),
                "the DTO must be released before the queue is drained"
            );
            assert!(receiver.recv().expect("the occupied slot").is_empty());
            receive_payload(&reader_writer, receiver, FrameKind::Result, target)
                .join()
                .expect("payload reader")
        });
        assert!(writer.deliver_completed(
            id,
            QueuePayload {
                dropped: dropped.clone(),
                calls: calls.clone(),
                text: "x".repeat(length),
            },
        ));
        let (_, was_chunked) = reader.join().expect("reader");
        assert_eq!(was_chunked, length > MAX_CONTROL_FRAME as usize);
        assert!(dropped.load(Ordering::Acquire));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(writer.queued_bytes(), 0);
    }
}

#[test]
fn a_typed_serialization_failure_reports_encode_failed_without_committing() {
    let (writer, receiver) = writer(Limits::default());
    let dropped = Cell::new(false);
    let calls = Cell::new(0);
    let id = RequestId::new("test", Epoch(1), 1);
    assert!(!writer.deliver_completed(
        id.clone(),
        OwnedPayload {
            dropped: &dropped,
            calls: &calls,
            payload: String::new(),
            fail: true,
        },
    ));
    assert!(dropped.get());
    assert_eq!(calls.get(), 1);
    let frame = receiver
        .try_recv()
        .expect("an explicit serialization failure");
    let (_, result): (_, OperationResult) = decode(&frame, &writer.limits()).expect("failure");
    assert_eq!(result.id, id);
    let Outcome::Failed { error } = result.outcome else {
        panic!("a serialization failure must not report completion")
    };
    assert_eq!(error.code, "encode_failed");
    assert_eq!(
        error.message,
        "the daemon could not encode its answer: deliberate serialization failure"
    );
    assert!(receiver.try_recv().is_err(), "no partial result");
    assert!(!writer.is_closed());
    assert_eq!(writer.next_transfer(), 1);
}

#[test]
fn an_oversized_typed_reply_keeps_the_original_uncommitted() {
    let limits = Limits {
        max_chunked_bytes: MAX_CONTROL_FRAME,
        ..Limits::default()
    };
    let (writer, receiver) = writer(limits);
    let id = RequestId::new("test", Epoch(1), 1);
    assert!(!writer.deliver_completed(id.clone(), "x".repeat(MAX_CONTROL_FRAME as usize + 1)));
    let frame = receiver.try_recv().expect("an explicit oversized failure");
    let (_, result): (_, OperationResult) = decode(&frame, &limits).expect("failure");
    assert_eq!(result.id, id);
    let Outcome::Failed { error } = result.outcome else {
        panic!("an oversized result must fail")
    };
    assert_eq!(error.code, "oversized");
    assert!(receiver.try_recv().is_err(), "no partial chunks");
    assert!(!writer.is_closed());
    assert_eq!(writer.next_transfer(), 1);
}

#[test]
fn disconnected_writers_reject_typed_replies_and_release_the_dto() {
    let (writer, receiver) = writer(Limits::default());
    drop(receiver);
    let dropped = Cell::new(false);
    let calls = Cell::new(0);
    assert!(!writer.deliver_completed(
        RequestId::new("test", Epoch(1), 1),
        OwnedPayload {
            dropped: &dropped,
            calls: &calls,
            payload: "test".into(),
            fail: false,
        },
    ));
    assert!(dropped.get());
    assert_eq!(calls.get(), 1);
    assert_eq!(writer.queued_bytes(), 0);
    assert!(writer.is_closed());
}
