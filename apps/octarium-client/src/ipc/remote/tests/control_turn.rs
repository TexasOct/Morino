//! A pending probe gets a frame boundary without admitting another business batch.
use octarium_protocol::{CHUNK_REASSEMBLY_TIMEOUT, ChunkAssembler};

use super::*;

struct ProbeDuringBatch {
    heartbeat: Arc<Mutex<heartbeat::Heartbeat>>,
    frames: Arc<Mutex<Vec<Vec<u8>>>>,
    fail_ping: bool,
    close_on_ping: Option<Arc<ControlLane>>,
}

impl Transport for ProbeDuringBatch {
    fn send(&mut self, bytes: &[u8]) -> Result<(), TransportError> {
        let limits = octarium_protocol::Limits::default();
        let (header, _) = octarium_protocol::decode_payload(bytes, &limits).unwrap();
        let mut frames = self.frames.lock_or_recover();
        frames.push(bytes.to_vec());
        if frames.len() == 1 {
            assert_eq!(header.kind, FrameKind::Chunk);
            let mut state = self.heartbeat.lock_or_recover();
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

fn client_with_probe(fail_ping: bool) -> (RemoteClient, Arc<Mutex<Vec<Vec<u8>>>>) {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let mut client = test_client(CapturedFrames(frames.clone()));
    client.writer = Mutex::new(Box::new(ProbeDuringBatch {
        heartbeat: client.heartbeat.clone(),
        frames: frames.clone(),
        fail_ping,
        close_on_ping: None,
    }));
    (client, frames)
}

#[test]
fn an_already_delivered_reply_is_not_lost_to_a_following_close() {
    struct CompleteThenClose {
        lane: Arc<ControlLane>,
    }
    impl Transport for CompleteThenClose {
        fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
            let (_, payload) =
                octarium_protocol::decode_payload(frame, &octarium_protocol::Limits::default())
                    .unwrap();
            let request: OperationRequest = deserialize(payload).unwrap();
            self.lane.inbox.deliver_result(OperationResult {
                id: request.id,
                outcome: Outcome::Completed {
                    body: serde_json::json!({ "settled": true }),
                },
            });
            self.lane.record_first_failure(Invalidation {
                reason: InvalidationReason::EndOfStream,
                error_code: None,
                detail: "EOF after delivered reply".into(),
            });
            Ok(())
        }
        fn receive(&mut self) -> Result<Vec<u8>, TransportError> {
            unreachable!()
        }
    }
    let mut client = test_client(CapturedFrames(Arc::new(Mutex::new(Vec::new()))));
    client.writer = Mutex::new(Box::new(CompleteThenClose {
        lane: client.control_lane.clone(),
    }));
    let reply = client
        .call_value(
            octarium_wire::catalog::OPERATION_QUERY,
            serde_json::json!({}),
        )
        .unwrap();
    assert_eq!(reply, serde_json::json!({ "settled": true }));
}

#[test]
fn a_reader_fence_during_ping_prevents_the_next_business_frame() {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let mut client = test_client(CapturedFrames(frames.clone()));
    client.writer = Mutex::new(Box::new(ProbeDuringBatch {
        heartbeat: client.heartbeat.clone(),
        frames: frames.clone(),
        fail_ping: false,
        close_on_ping: Some(client.control_lane.clone()),
    }));
    assert!(matches!(
        client.send_without_wait(
            octarium_wire::catalog::OPERATION_QUERY,
            serde_json::json!({ "text": "x".repeat(1_100_000) })
        ),
        Err(RemoteError::Closed(_))
    ));
    assert_eq!(
        frames.lock_or_recover().len(),
        2,
        "no business frame after the reader fence"
    );
}

#[test]
fn pending_ping_is_sent_between_chunks_without_reordering_the_batch() {
    let (client, frames) = client_with_probe(false);
    client
        .send_without_wait(
            octarium_wire::catalog::OPERATION_QUERY,
            serde_json::json!({ "text": "x".repeat(1_100_000) }),
        )
        .unwrap();
    let frames = frames.lock_or_recover();
    let limits = octarium_protocol::Limits::default();
    let kinds: Vec<_> = frames
        .iter()
        .map(|bytes| {
            octarium_protocol::decode_payload(bytes, &limits)
                .unwrap()
                .0
                .kind
        })
        .collect();
    assert_eq!(kinds[0], FrameKind::Chunk);
    assert_eq!(
        kinds[1],
        FrameKind::Ping,
        "pending control must get the next complete-frame boundary"
    );
    assert!(kinds[2..].iter().all(|kind| *kind == FrameKind::Chunk));
    let (_, nonce) = octarium_protocol::decode_payload(&frames[1], &limits).unwrap();
    assert_eq!(nonce, [9; 16]);
    let mut assembler = ChunkAssembler::new(1, CHUNK_REASSEMBLY_TIMEOUT);
    let mut completed = None;
    for frame in frames.iter().filter(|bytes| {
        octarium_protocol::decode_payload(bytes, &limits)
            .unwrap()
            .0
            .kind
            == FrameKind::Chunk
    }) {
        let (_, payload) = octarium_protocol::decode_payload(frame, &limits).unwrap();
        completed = assembler
            .push(
                octarium_protocol::decode_chunk(payload, &limits).unwrap(),
                Instant::now(),
            )
            .unwrap();
    }
    let request: OperationRequest = deserialize(&completed.unwrap().bytes).unwrap();
    assert_eq!(request.arguments["text"].as_str().unwrap().len(), 1_100_000);
}

#[test]
fn ping_write_failure_between_chunks_fences_the_remaining_batch() {
    let (client, frames) = client_with_probe(true);
    let original = RequestId::new("capture", octarium_protocol::Epoch(1), 500);
    let receive = client
        .control_lane
        .inbox
        .register(original, None, false)
        .unwrap();
    assert!(matches!(
        client.send_without_wait(
            octarium_wire::catalog::OPERATION_QUERY,
            serde_json::json!({ "text": "x".repeat(1_100_000) }),
        ),
        Err(RemoteError::Transport(TransportError::Timeout))
    ));
    assert_eq!(
        client.invalidation().unwrap().reason,
        InvalidationReason::Transport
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
        client.send_without_wait(
            octarium_wire::catalog::OPERATION_QUERY,
            serde_json::json!({})
        ),
        Err(RemoteError::Closed(_))
    ));
    assert_eq!(frames.lock_or_recover().len(), 2);
}
