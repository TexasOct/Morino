use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use octarium_protocol::{
    CHUNK_REASSEMBLY_TIMEOUT, ChannelId, ChunkAssembler, ChunkTarget, CodecError, Epoch, FrameKind,
    Limits, OperationResult, Outcome, RequestId, decode, deserialize, encode_payload, serialize,
};
use octarium_wire::{
    error::WireBackendError,
    ids::{WireBackendId, WireResourceKey},
    lifecycle::{WireSubscriptionEvent, WireSubscriptionEventBody},
};
use serde::{Serialize, Serializer};
use serde_json::json;

use super::super::writer::{PreparedPayload, Writer};
use crate::ipc::outcome;

mod completed;

const MAX_CONTROL_FRAME: u32 = Limits::CEILING.max_control_frame;

fn writer(limits: Limits) -> (Writer, Receiver<Vec<u8>>) {
    let (sender, receiver) = mpsc::sync_channel(1);
    (Writer::for_test(sender, limits), receiver)
}

fn result(length: usize) -> OperationResult {
    OperationResult {
        id: RequestId::new("test", Epoch(1), 1),
        outcome: Outcome::completed(json!({ "text": "x".repeat(length) })),
    }
}

fn event(length: usize) -> WireSubscriptionEvent {
    WireSubscriptionEvent {
        subscription: 9,
        revision: 3,
        event: WireSubscriptionEventBody::Diagnostic {
            resource: WireResourceKey::Backend {
                backend: WireBackendId {
                    value: "test".into(),
                },
            },
            error: WireBackendError::invalid("x".repeat(length)),
        },
    }
}

struct Counted<'a, T> {
    calls: &'a Cell<usize>,
    payload: &'a T,
}

struct OwnedPayload<'a> {
    dropped: &'a Cell<bool>,
    calls: &'a Cell<usize>,
    payload: String,
    fail: bool,
}

impl Serialize for OwnedPayload<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        self.calls.set(self.calls.get() + 1);
        if self.fail {
            Err(serde::ser::Error::custom(
                "deliberate serialization failure",
            ))
        } else {
            self.payload.serialize(serializer)
        }
    }
}

impl Drop for OwnedPayload<'_> {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

#[test]
fn preparation_releases_owned_payloads_before_delivery_including_on_errors() {
    for (length, fail) in [
        (16, false),
        (MAX_CONTROL_FRAME as usize + 1, false),
        (16, true),
    ] {
        let (writer, _receiver) = writer(Limits::default());
        let dropped = Cell::new(false);
        let calls = Cell::new(0);
        let prepared = writer.prepare_payload(
            FrameKind::Event,
            OwnedPayload {
                dropped: &dropped,
                calls: &calls,
                payload: "x".repeat(length),
                fail,
            },
        );
        assert!(dropped.get(), "the DTO must not survive into queue waits");
        assert_eq!(calls.get(), 1);
        if fail {
            assert!(matches!(prepared, Err(CodecError::Encode(_))));
        } else {
            let prepared = prepared.expect("prepared bytes survive the DTO");
            assert_eq!(
                matches!(prepared, PreparedPayload::Chunked(_)),
                length > MAX_CONTROL_FRAME as usize
            );
        }
    }
}

#[test]
fn closed_writers_reject_events_without_allocating_a_transfer_or_queuing_frames() {
    let (writer, receiver) = writer(Limits::default());
    writer.force_close();
    assert!(!writer.send_event(event(MAX_CONTROL_FRAME as usize + 1)));
    assert!(receiver.try_recv().is_err());
    assert_eq!(writer.queued_bytes(), 0);
    assert_eq!(writer.next_transfer(), 1);
}

impl<T: Serialize> Serialize for Counted<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        self.calls.set(self.calls.get() + 1);
        self.payload.serialize(serializer)
    }
}

fn assert_serialized_once<T: Serialize>(kind: FrameKind, payload: &T, chunked: bool) {
    let (writer, _receiver) = writer(Limits::default());
    let calls = Cell::new(0);
    let prepared = writer
        .prepare_payload(
            kind,
            &Counted {
                calls: &calls,
                payload,
            },
        )
        .expect("prepare the payload");
    assert_eq!(
        calls.get(),
        1,
        "one serialization even when the frame is too large"
    );
    let expected = serialize(payload).expect("reference serialization");
    match prepared {
        PreparedPayload::Frame(frame) => {
            assert!(!chunked);
            assert_eq!(
                frame,
                encode_payload(kind, writer.channel(), &expected, &writer.limits())
                    .expect("reference frame")
            );
        }
        PreparedPayload::Chunked(bytes) => {
            assert!(chunked);
            assert_eq!(bytes, expected);
            assert_eq!(
                bytes.capacity(),
                bytes.len(),
                "no spare capacity retained during a transfer"
            );
        }
    }
}

#[test]
fn results_and_events_are_serialized_once_for_both_delivery_paths() {
    for length in [16, MAX_CONTROL_FRAME as usize + 1] {
        let chunked = length > MAX_CONTROL_FRAME as usize;
        assert_serialized_once(FrameKind::Result, &result(length), chunked);
        assert_serialized_once(FrameKind::Event, &event(length), chunked);
    }
}

// Drain a one-slot writer queue on a real consumer thread, returning only the
// completed object rather than retaining every binary chunk frame.
fn receive_payload(
    writer: &Writer,
    receiver: Receiver<Vec<u8>>,
    kind: FrameKind,
    target: ChunkTarget,
) -> thread::JoinHandle<(Vec<u8>, bool)> {
    let queued_bytes = writer.queued_bytes_handle();
    let limits = writer.limits();
    thread::spawn(move || {
        let mut assembler = ChunkAssembler::new(1, CHUNK_REASSEMBLY_TIMEOUT);
        let mut expected_index = 0;
        loop {
            let frame = receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("a queued frame");
            queued_bytes.fetch_sub(frame.len(), Ordering::AcqRel);
            let header =
                octarium_protocol::FrameHeader::decode(&frame[..octarium_protocol::HEADER_BYTES])
                    .expect("frame header");
            assert_eq!(header.channel, ChannelId::CONTROL);
            if header.kind == kind {
                assert_eq!(
                    expected_index, 0,
                    "no partial chunked object before a normal frame"
                );
                return (frame[octarium_protocol::HEADER_BYTES..].to_vec(), false);
            }
            assert_eq!(header.kind, FrameKind::Chunk);
            let (_, payload) =
                octarium_protocol::decode_payload(&frame, &limits).expect("the chunk frame");
            let fragment = octarium_protocol::decode_chunk(payload, &limits)
                .expect("the binary chunk decoder");
            assert_eq!(fragment.target, target);
            assert_eq!(fragment.transfer, 1);
            assert_eq!(fragment.index, expected_index);
            expected_index += 1;
            if let Some(complete) = assembler
                .push(fragment, Instant::now())
                .expect("reassembly")
            {
                assert_eq!(complete.target, target);
                return (complete.bytes, true);
            }
        }
    })
}

#[test]
fn results_roundtrip_through_a_bounded_writer_queue_including_chunked_results() {
    for length in [16, MAX_CONTROL_FRAME as usize + 1] {
        let payload = result(length);
        let expected = serialize(&payload).expect("reference result");
        let target = ChunkTarget::Result(payload.id.clone());
        let (writer, receiver) = writer(Limits::default());
        let reader = receive_payload(&writer, receiver, FrameKind::Result, target);
        assert!(writer.deliver_result(payload));
        let (bytes, chunked) = reader.join().expect("reader");
        assert_eq!(bytes, expected);
        assert_eq!(chunked, length > MAX_CONTROL_FRAME as usize);
        assert_eq!(writer.queued_bytes(), 0);
        assert!(!writer.is_closed());
    }
}

#[test]
fn history_page_stream_exceeds_the_generic_object_limit() {
    use octarium_domain::session::history::CanonicalEntryKind as WireCanonicalEntryKind;
    use octarium_protocol::{HistoryData, decode_payload};
    use octarium_wire::{
        catalog::WireQueryResult,
        conversation::{
            WireEntryMetadata, WireSessionEntry, WireSessionEntryKind, WireSessionHistoryPage,
        },
        ids::{WireBackendId, WireServiceId, WireSessionKey, WireWorkspaceKey},
    };

    let limits = Limits {
        max_control_frame: 1024,
        max_chunked_bytes: 4096,
        ..Limits::default()
    };
    let id = RequestId::new("test", Epoch(1), 7);
    let reply = WireQueryResult::SessionHistoryPage(WireSessionHistoryPage {
        session: WireSessionKey {
            workspace: WireWorkspaceKey {
                backend: "test".into(),
                workspace: "workspace".into(),
            },
            session: "session".into(),
        },
        service: WireServiceId {
            backend: WireBackendId {
                value: "test".into(),
            },
            epoch: 1,
        },
        incarnation: 1,
        view: "view".into(),
        continuity: None,
        next_older: Some("cursor".into()),
        entries: vec![WireSessionEntry {
            meta: WireEntryMetadata {
                id: Some("record".into()),
                parent_id: None,
                timestamp: None,
                raw: json!({ "content": "雪🦀".repeat(12_000) }).into(),
                canonical_kind: WireCanonicalEntryKind::Unknown,
            },
            kind: WireSessionEntryKind::Usage,
        }],
        source_bytes: 0,
        scanned_bytes: 0,
    });
    let expected = serde_json::to_vec(&reply).unwrap();
    assert!(expected.len() > limits.max_chunked_bytes as usize);
    let (writer, receiver) = writer(limits);
    let accounting = writer.queued_bytes_handle();
    let sequence = id.sequence;
    let read = thread::spawn(move || {
        let mut data = Vec::new();
        loop {
            let frame = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
            accounting.fetch_sub(frame.len(), Ordering::AcqRel);
            let (header, bytes) = decode_payload(&frame, &limits).unwrap();
            assert_eq!(header.kind, FrameKind::HistoryData);
            let fragment = HistoryData::decode(bytes).unwrap();
            assert_eq!(fragment.sequence, sequence);
            assert_eq!(fragment.offset, data.len() as u64);
            if fragment.bytes.is_empty() {
                return data;
            }
            data.extend_from_slice(fragment.bytes);
        }
    });
    writer.send_history_page(&id, &reply);
    assert_eq!(read.join().unwrap(), expected);
    assert!(!writer.is_closed());
    assert_eq!(writer.queued_bytes(), 0);
}

#[test]
fn workspace_sized_result_above_the_former_64_mib_ceiling_is_delivered() {
    const REPORTED_BYTES: usize = 67_586_235;
    let envelope_bytes = serialize(&result(0)).expect("empty result envelope").len();
    let payload = result(REPORTED_BYTES - envelope_bytes);
    let target = ChunkTarget::Result(payload.id.clone());
    let (writer, receiver) = writer(Limits::default());
    let reader = receive_payload(&writer, receiver, FrameKind::Result, target);
    let delivered = writer.deliver_result(payload);
    let (bytes, chunked) = reader.join().expect("reader");
    assert!(
        delivered,
        "workspace acquisition must not receive Oversized"
    );
    assert!(chunked);
    assert_eq!(bytes.len(), REPORTED_BYTES);
    let received: OperationResult = deserialize(&bytes).expect("the original completed result");
    assert!(matches!(received.outcome, Outcome::Completed { .. }));
    assert_eq!(writer.queued_bytes(), 0);
    assert!(!writer.is_closed());
}

#[test]
fn events_roundtrip_through_a_bounded_writer_queue_including_chunked_events() {
    for length in [16, MAX_CONTROL_FRAME as usize + 1] {
        let payload = event(length);
        let expected = serialize(&payload).expect("reference event");
        let (writer, receiver) = writer(Limits::default());
        let reader = receive_payload(
            &writer,
            receiver,
            FrameKind::Event,
            ChunkTarget::Event(payload.subscription),
        );
        assert!(writer.send_event(payload));
        let (bytes, chunked) = reader.join().expect("reader");
        assert_eq!(bytes, expected);
        assert_eq!(chunked, length > MAX_CONTROL_FRAME as usize);
        assert_eq!(writer.queued_bytes(), 0);
        assert!(!writer.is_closed());
    }
}

#[test]
fn an_oversized_result_still_reports_failure_instead_of_committing_the_original() {
    let limits = Limits {
        max_chunked_bytes: MAX_CONTROL_FRAME,
        ..Limits::default()
    };
    let (writer, receiver) = writer(limits);
    let payload = result(MAX_CONTROL_FRAME as usize + 1);
    let id = payload.id.clone();
    assert!(!writer.deliver_result(payload));
    let frame = receiver.try_recv().expect("an explicit failure");
    let (header, failed): (_, OperationResult) = decode(&frame, &limits).expect("failure result");
    assert_eq!(header.kind, FrameKind::Result);
    assert_eq!(failed.id, id);
    let Outcome::Failed { error } = failed.outcome else {
        panic!("an oversized result must fail")
    };
    assert_eq!(error.code, "oversized");
    assert!(receiver.try_recv().is_err(), "no partial fragments");
    assert_eq!(writer.next_transfer(), 1);
    assert!(!writer.is_closed());
}

#[test]
fn chunk_delivery_failure_closes_without_fabricating_oversized() {
    let (writer, receiver) = writer(Limits {
        max_control_frame: 1024,
        max_chunked_bytes: 4096,
        ..Limits::default()
    });
    // The object fits, but its chunk envelope cannot fit this frame limit.
    // Encoding/delivery failure is not proof that the object was Oversized.
    assert!(!writer.deliver_result(result(1024)));
    assert!(writer.is_closed());
    assert!(receiver.try_recv().is_err());
}

#[test]
fn an_oversized_event_is_rejected_without_queuing_partial_fragments() {
    let limits = Limits {
        max_chunked_bytes: MAX_CONTROL_FRAME,
        ..Limits::default()
    };
    let (writer, receiver) = writer(limits);
    assert!(!writer.send_event(event(MAX_CONTROL_FRAME as usize + 1)));
    assert!(receiver.try_recv().is_err());
    assert_eq!(writer.queued_bytes(), 0);
    assert_eq!(writer.next_transfer(), 1);
    assert!(!writer.is_closed());
}
