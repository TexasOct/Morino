//! A pending probe gets a frame boundary without admitting another business batch.
use morino_protocol::{
    self as protocol, CHUNK_REASSEMBLY_TIMEOUT, ChunkAssembler, ChunkFrame, Epoch, OperationName,
    OperationResult, Outcome, RequestId, deserialize,
};
use morino_wire::catalog::OPERATION_QUERY;
use serde_json::Value;

use super::*;
use crate::ipc::inbound::Reply;

#[test]
fn an_oversized_request_round_trips_through_chunk_frames() {
    let limits = protocol::Limits::default();
    let request = OperationRequest::new(
        RequestId::new("backend", Epoch(1), 7),
        OperationName::new(OPERATION_QUERY).expect("a valid operation"),
    )
    .with_arguments(serde_json::json!({ "text": "x".repeat(1_100_000) }));
    let frames = request_frames(&request, &limits).expect("the chunked request frames");
    assert!(frames.len() > 1, "the request must span several chunks");
    let mut assembler = ChunkAssembler::new(1, CHUNK_REASSEMBLY_TIMEOUT);
    let mut reassembled = None;
    for frame in frames {
        let (header, payload) = protocol::decode_payload(&frame, &limits).expect("a chunk frame");
        assert_eq!(header.kind, FrameKind::Chunk);
        let chunk: ChunkFrame = protocol::decode_chunk(payload, &limits).expect("a chunk payload");
        assert_eq!(chunk.target, ChunkTarget::Request(request.id.clone()));
        if let Some(done) = assembler
            .push(chunk, std::time::Instant::now())
            .expect("a valid chunk")
        {
            reassembled = Some(done.bytes);
        }
    }
    let bytes = reassembled.expect("the completed upload");
    let decoded: OperationRequest = protocol::deserialize(&bytes).expect("the reassembled request");
    assert_eq!(decoded, request);
}

#[test]
fn request_chunking_respects_a_smaller_negotiated_object_limit() {
    let limits = protocol::Limits {
        max_chunked_bytes: 1 << 20,
        ..Default::default()
    };
    let request = OperationRequest::new(
        RequestId::new("backend", Epoch(1), 7),
        OperationName::new(OPERATION_QUERY).expect("a valid operation"),
    )
    .with_arguments(serde_json::json!({ "text": "x".repeat(1_100_000) }));
    assert!(matches!(
        request_frames(&request, &limits),
        Err(WriteError::Oversized { limit }) if limit == 1 << 20
    ));
}

type CapturedFrames = Arc<Mutex<Vec<Vec<u8>>>>;

struct ProbeDuringBatch {
    heartbeat: HeartbeatEvents,
    frames: CapturedFrames,
    fail_ping: bool,
    close_on_ping: Option<Arc<ControlLane>>,
}

impl Transport for ProbeDuringBatch {
    fn send(&mut self, bytes: &[u8]) -> Result<(), TransportError> {
        let limits = protocol::Limits::default();
        let (header, _) = protocol::decode_payload(bytes, &limits).unwrap();
        let mut frames = self.frames.lock_or_recover();
        frames.push(bytes.to_vec());
        if frames.len() == 1 {
            assert_eq!(header.kind, FrameKind::Chunk);
            let mut state = self.heartbeat.0.lock_or_recover();
            let now = Instant::now();
            // Arrange a probe while the original sender owns the writer. No
            // heartbeat thread or scheduler race can supply this test's turn.
            state.queue_test_probe(now, [9; 16]);
        }
        if header.kind == FrameKind::Ping
            && let Some(lane) = &self.close_on_ping
        {
            lane.record_first_failure(Invalidation {
                reason: InvalidationReason::EndOfStream,
                error_code: None,
                detail: "reader fenced during Ping write".into(),
            });
        }
        if self.fail_ping && header.kind == FrameKind::Ping {
            return Err(TransportError::Timeout);
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        Err(TransportError::Closed)
    }
}

struct NoIo;

impl Transport for NoIo {
    fn send(&mut self, _: &[u8]) -> Result<(), TransportError> {
        unreachable!()
    }
    fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
        unreachable!()
    }
}

fn writer_with_probe(
    fail_ping: bool,
    close_on_ping: bool,
) -> (Outbound, Arc<ControlLane>, CapturedFrames) {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let fence = Arc::new(ControlLane::new(Box::new(NoIo), |_| Vec::new()));
    let heartbeat = HeartbeatEvents::new();
    let writer = Outbound {
        writer: Mutex::new(Box::new(ProbeDuringBatch {
            heartbeat: heartbeat.clone(),
            frames: frames.clone(),
            fail_ping,
            close_on_ping: close_on_ping.then(|| fence.clone()),
        })),
        limits: Limits::default(),
        wire_schema: morino_wire::WIRE_SCHEMA_VERSION,
        lane: fence.clone(),
        heartbeat,
        probe_wake: Arc::default(),
    };
    (writer, fence, frames)
}

fn send(writer: &Outbound, arguments: Value) -> Result<(), WriteError> {
    let request = OperationRequest {
        id: RequestId::new("capture", Epoch(1), 501),
        name: OperationName::new(OPERATION_QUERY).unwrap(),
        arguments,
    };
    writer.send(writer.prepare(&request)?)
}

#[test]
fn a_reader_fence_during_ping_prevents_the_next_business_frame() {
    let (client, _, frames) = writer_with_probe(false, true);
    assert!(matches!(
        send(
            &client,
            serde_json::json!({ "text": "x".repeat(1_100_000) })
        ),
        Err(WriteError::Closed(_))
    ));
    assert_eq!(
        frames.lock_or_recover().len(),
        2,
        "no business frame after the reader fence"
    );
}

#[test]
fn pending_ping_is_sent_between_chunks_without_reordering_the_batch() {
    let (client, _, frames) = writer_with_probe(false, false);
    send(
        &client,
        serde_json::json!({ "text": "x".repeat(1_100_000) }),
    )
    .unwrap();
    let frames = frames.lock_or_recover();
    let limits = protocol::Limits::default();
    let kinds: Vec<_> = frames
        .iter()
        .map(|bytes| protocol::decode_payload(bytes, &limits).unwrap().0.kind)
        .collect();
    assert_eq!(kinds[0], FrameKind::Chunk);
    assert_eq!(
        kinds[1],
        FrameKind::Ping,
        "pending control must get the next complete-frame boundary"
    );
    assert!(kinds[2..].iter().all(|kind| *kind == FrameKind::Chunk));
    let (_, nonce) = protocol::decode_payload(&frames[1], &limits).unwrap();
    assert_eq!(nonce, [9; 16]);
    let mut assembler = ChunkAssembler::new(1, CHUNK_REASSEMBLY_TIMEOUT);
    let mut completed = None;
    for frame in frames.iter().filter(|bytes| {
        protocol::decode_payload(bytes, &limits).unwrap().0.kind == FrameKind::Chunk
    }) {
        let (_, payload) = protocol::decode_payload(frame, &limits).unwrap();
        completed = assembler
            .push(
                protocol::decode_chunk(payload, &limits).unwrap(),
                Instant::now(),
            )
            .unwrap();
    }
    let request: OperationRequest = deserialize(&completed.unwrap().bytes).unwrap();
    assert_eq!(request.arguments["text"].as_str().unwrap().len(), 1_100_000);
}

#[test]
fn ping_write_failure_between_chunks_fences_the_remaining_batch() {
    let (client, fence, frames) = writer_with_probe(true, false);
    let original = RequestId::new("capture", Epoch(1), 500);
    let receive = fence.inbox.register(original, None, false).unwrap();
    assert!(matches!(
        send(
            &client,
            serde_json::json!({ "text": "x".repeat(1_100_000) })
        ),
        Err(WriteError::Transport(TransportError::Timeout))
    ));
    assert_eq!(
        fence.closed_reason().as_deref(),
        Some("request frame write failed")
    );
    assert!(matches!(
        receive.wait(Duration::from_secs(1)).unwrap(),
        Reply::Result(OperationResult {
            outcome: Outcome::Unknown { .. },
            ..
        })
    ));
    assert_eq!(
        frames.lock_or_recover().len(),
        2,
        "no chunk may follow a failed Ping write"
    );
    assert!(matches!(
        send(&client, serde_json::json!({})),
        Err(WriteError::Closed(_))
    ));
    assert_eq!(frames.lock_or_recover().len(), 2);
}

#[test]
fn prepare_downgrades_request_schema_for_negotiated_older_peer() {
    let limits = protocol::Limits::default();
    let fence = Arc::new(ControlLane::new(Box::new(NoIo), |_| Vec::new()));
    let outbound = Outbound::new_with_wire_schema(Box::new(NoIo), limits, fence, 30);
    let request = OperationRequest::new(
        RequestId::new("backend", Epoch(1), 9),
        OperationName::new(OPERATION_QUERY).expect("valid operation"),
    )
    .with_arguments(serde_json::json!({
        "schema": morino_wire::WIRE_SCHEMA_VERSION,
        "payload": "keep",
    }));
    let PreparedRequest(frames) = outbound.prepare(&request).expect("prepare request");
    assert_eq!(frames.len(), 1);
    let (_, payload) = protocol::decode_payload(&frames[0], &limits).expect("decode payload");
    let decoded: OperationRequest = protocol::deserialize(payload).expect("deserialize request");
    assert_eq!(decoded.arguments["schema"], serde_json::json!(30));
    assert_eq!(decoded.arguments["payload"], serde_json::json!("keep"));
}
