use std::time::Instant;

use morino_protocol::{
    CHUNK_BYTES, CHUNK_REASSEMBLY_TIMEOUT, ChunkAssembler, ChunkError, ChunkFrame, ChunkTarget,
    Epoch, Limits, MAX_CHUNKED_BYTES, RequestId, decode_chunk, decode_payload, encode_chunk,
    negotiate, split_borrowed,
};

#[test]
fn session_sized_objects_round_trip_without_raising_frame_limits() {
    // The workspace that failed to open returned 67,586,235 serialized bytes,
    // just beyond the former 64 MiB object ceiling. Exercise uploads, results
    // and subscription events without retaining an owned copy of every chunk.
    let bytes = vec![b'x'; 67_586_235];
    let limits = Limits::default();
    assert_eq!(limits.max_control_frame, 1 << 20);
    assert_eq!(limits.max_bulk_frame, 16 << 20);
    let request = RequestId::new("backend", Epoch(1), 1);
    for target in [
        ChunkTarget::Request(request.clone()),
        ChunkTarget::Result(request),
        ChunkTarget::Event(1),
    ] {
        let chunks = split_borrowed(&target, 1, &bytes)
            .expect("a session snapshot larger than one bulk frame must still be chunkable");
        let mut assembler = ChunkAssembler::for_connection(4, CHUNK_REASSEMBLY_TIMEOUT, &limits);
        let mut completed = None;
        for chunk in chunks {
            let encoded = encode_chunk(&chunk, &limits)
                .expect("each chunk must fit the unchanged control-frame limit");
            let (_, payload) = decode_payload(&encoded, &limits).expect("a bounded frame");
            let chunk = decode_chunk(payload, &limits).expect("the binary chunk payload");
            if let Some(done) = assembler.push(chunk, Instant::now()).expect("reassembly") {
                assert!(completed.is_none(), "one completion per transfer");
                completed = Some(done);
            }
        }
        let completed = completed.expect("the complete session-sized object");
        assert_eq!(completed.target, target);
        assert_eq!(completed.bytes, bytes);
    }
}

#[test]
fn a_lower_offer_preserves_the_former_64_mib_ceiling_in_both_directions() {
    let lower = Limits {
        max_chunked_bytes: 64 << 20,
        ..Limits::default()
    };
    for (client, server) in [(lower, Limits::default()), (Limits::default(), lower)] {
        let agreed = negotiate(client, server).expect("negotiate the lower ceiling");
        assert_eq!(agreed.max_chunked_bytes, 64 << 20);
        assert_eq!(agreed.max_control_frame, 1 << 20);
        assert_eq!(agreed.max_bulk_frame, 16 << 20);
        let mut assembler = ChunkAssembler::for_connection(1, CHUNK_REASSEMBLY_TIMEOUT, &agreed);
        assert_eq!(
            assembler.push(first_chunk(1, 67_586_235), Instant::now()),
            Err(ChunkError::Oversized {
                total_bytes: 67_586_235,
                limit: 64 << 20,
            })
        );
        assert!(assembler.push(first_chunk(2, 1), Instant::now()).is_ok());
    }
}

#[test]
fn legacy_peers_keep_the_original_object_ceiling_in_both_directions() {
    let mut legacy_json = serde_json::to_value(Limits::default()).expect("serialized limits");
    legacy_json
        .as_object_mut()
        .expect("limits are an object")
        .remove("max_chunked_bytes");
    let legacy: Limits = serde_json::from_value(legacy_json).expect("legacy limits");
    assert_eq!(legacy.max_chunked_bytes, 16 << 20);
    for (client, server) in [(legacy, Limits::default()), (Limits::default(), legacy)] {
        let agreed = negotiate(client, server).expect("legacy-compatible negotiation");
        assert_eq!(agreed.max_chunked_bytes, 16 << 20);
        let mut assembler = ChunkAssembler::for_connection(4, CHUNK_REASSEMBLY_TIMEOUT, &agreed);
        let error = assembler
            .push(first_chunk(1, 16 * 1024 * 1024 + 1), Instant::now())
            .expect_err("the negotiated ceiling must be enforced before reserving memory");
        assert_eq!(
            error,
            ChunkError::Oversized {
                total_bytes: 16 * 1024 * 1024 + 1,
                limit: 16 * 1024 * 1024,
            }
        );
        assert!(assembler.push(first_chunk(2, 1), Instant::now()).is_ok());
    }
}

fn first_chunk(subscription: u64, total_bytes: u64) -> ChunkFrame {
    ChunkFrame {
        target: ChunkTarget::Event(subscription),
        transfer: subscription,
        index: 0,
        total: total_bytes.div_ceil(CHUNK_BYTES as u64) as u32,
        total_bytes,
        data: vec![0; (CHUNK_BYTES as u64).min(total_bytes) as usize],
    }
}

#[test]
fn objects_above_the_new_ceiling_are_rejected_before_reserving_memory() {
    let mut assembler =
        ChunkAssembler::for_connection(1, CHUNK_REASSEMBLY_TIMEOUT, &Limits::default());
    assert_eq!(
        assembler.push(first_chunk(1, MAX_CHUNKED_BYTES + 1), Instant::now()),
        Err(ChunkError::Oversized {
            total_bytes: MAX_CHUNKED_BYTES + 1,
            limit: MAX_CHUNKED_BYTES,
        })
    );
    assert!(assembler.push(first_chunk(2, 1), Instant::now()).is_ok());
}

#[test]
fn aggregate_reservations_remain_bounded_for_large_objects() {
    let now = Instant::now();
    let mut assembler =
        ChunkAssembler::for_connection(8, CHUNK_REASSEMBLY_TIMEOUT, &Limits::default());
    let full = first_chunk(1, MAX_CHUNKED_BYTES);
    assert!(
        assembler
            .push(full.clone(), now)
            .expect("one maximum object")
            .is_none()
    );
    // The production aggregate budget must stay at 96 MiB even though one
    // object can now reserve 80 MiB of it.
    let remaining = 96 * 1024 * 1024 - MAX_CHUNKED_BYTES;
    assert_eq!(
        assembler.push(first_chunk(2, remaining + 1), now),
        Err(ChunkError::Memory)
    );
    assert!(
        assembler.push(first_chunk(2, remaining), now).is_ok(),
        "interleaved objects can fill, but not exceed, the aggregate budget"
    );
    assert!(assembler.discard_target(&ChunkTarget::Event(2)));
    assert_eq!(
        assembler.push(full, now),
        Err(ChunkError::OutOfOrder {
            expected: 1,
            received: 0
        })
    );
    assert!(
        assembler
            .push(first_chunk(2, MAX_CHUNKED_BYTES), now)
            .is_ok(),
        "discard must release the reservation"
    );
    assert_eq!(
        assembler.expire(now + CHUNK_REASSEMBLY_TIMEOUT),
        vec![ChunkTarget::Event(2)]
    );
    assert!(
        assembler
            .push(first_chunk(3, MAX_CHUNKED_BYTES), now)
            .is_ok(),
        "expiry must release the reservation"
    );
}
