mod streaming;

use super::*;
use crate::handshake::Epoch;

fn request(sequence: u64) -> RequestId {
    RequestId::new("backend", Epoch(1), sequence)
}

#[test]
fn chunks_reassemble_with_interleaved_targets() {
    let mut assembler = ChunkAssembler::new(4, CHUNK_REASSEMBLY_TIMEOUT);
    let first = split(
        ChunkTarget::Result(request(1)),
        1,
        &vec![7u8; CHUNK_BYTES + 3],
    )
    .expect("split");
    let second = split(ChunkTarget::Result(request(2)), 2, &[9u8; 10]).expect("split");
    assert_eq!(first.len(), 2);
    let now = std::time::Instant::now();
    assert!(
        assembler
            .push(first[0].clone(), now)
            .expect("first")
            .is_none()
    );
    let other = assembler
        .push(second[0].clone(), now)
        .expect("other")
        .expect("the other target is complete");
    assert_eq!(other.bytes, vec![9u8; 10]);
    let done = assembler
        .push(first[1].clone(), now)
        .expect("second")
        .expect("complete");
    assert_eq!(done.bytes.len(), CHUNK_BYTES + 3);
    assert_eq!(done.target, ChunkTarget::Result(request(1)));
}

#[test]
fn duplicate_chunks_are_refused_without_retaining_partial_state() {
    let mut assembler = ChunkAssembler::new(4, CHUNK_REASSEMBLY_TIMEOUT);
    let frames = split(ChunkTarget::Event(9), 4, &vec![1u8; CHUNK_BYTES + 1]).expect("split");
    let now = std::time::Instant::now();
    assert!(
        assembler
            .push(frames[0].clone(), now)
            .expect("first")
            .is_none()
    );
    let error = assembler
        .push(frames[0].clone(), now)
        .expect_err("duplicate");
    assert!(matches!(error, ChunkError::OutOfOrder { .. }));
}

#[test]
fn a_missing_middle_chunk_is_out_of_order_and_releases_its_budget() {
    let mut assembler = ChunkAssembler::with_limits(4, CHUNK_REASSEMBLY_TIMEOUT, 100);
    let now = std::time::Instant::now();
    let first = ChunkFrame {
        target: ChunkTarget::Event(7),
        transfer: 1,
        index: 0,
        total: 3,
        total_bytes: 60,
        data: vec![1; 20],
    };
    assert!(
        assembler
            .push(first, now)
            .expect("the first chunk")
            .is_none()
    );

    let third = ChunkFrame {
        target: ChunkTarget::Event(7),
        transfer: 1,
        index: 2,
        total: 3,
        total_bytes: 60,
        data: vec![3; 20],
    };
    let error = assembler
        .push(third, now)
        .expect_err("the missing middle chunk");
    assert!(
        matches!(
            error,
            ChunkError::OutOfOrder {
                expected: 1,
                received: 2
            }
        ),
        "the assembler must report the missing middle: {error:?}"
    );

    // The failed transfer must release its reservation: a second object
    // that could not fit beside it now succeeds.
    let replacement = ChunkFrame {
        target: ChunkTarget::Event(8),
        transfer: 2,
        index: 0,
        total: 1,
        total_bytes: 60,
        data: vec![2; 60],
    };
    let done = assembler
        .push(replacement, now)
        .expect("the released budget")
        .expect("a one-chunk object is complete");
    assert_eq!(done.bytes, vec![2; 60]);
}

#[test]
fn over_ceiling_objects_are_refused_before_reassembly() {
    let frame = ChunkFrame {
        target: ChunkTarget::Event(1),
        transfer: 1,
        index: 0,
        total: 2,
        total_bytes: MAX_CHUNKED_BYTES + 1,
        data: vec![0; 4],
    };
    assert!(matches!(
        validate_frame(&frame),
        Err(ChunkError::Oversized { .. })
    ));
}

#[test]
fn an_empty_object_is_one_complete_empty_chunk() {
    let frames = split(ChunkTarget::Request(request(7)), 7, &[]).expect("split");
    assert_eq!(frames.len(), 1);
    assert_eq!(frames[0].total, 1);
    assert_eq!(frames[0].total_bytes, 0);
    let mut assembler = ChunkAssembler::new(2, CHUNK_REASSEMBLY_TIMEOUT);
    let done = assembler
        .push(frames[0].clone(), std::time::Instant::now())
        .expect("push")
        .expect("complete");
    assert!(done.bytes.is_empty());
}

#[test]
fn request_uploads_reassemble_with_their_target() {
    let mut assembler = ChunkAssembler::new(2, CHUNK_REASSEMBLY_TIMEOUT);
    let frames = split(
        ChunkTarget::Request(request(8)),
        8,
        &vec![3u8; CHUNK_BYTES + 1],
    )
    .expect("split");
    let now = std::time::Instant::now();
    assembler.push(frames[0].clone(), now).expect("first");
    let done = assembler
        .push(frames[1].clone(), now)
        .expect("second")
        .expect("complete");
    assert_eq!(done.target, ChunkTarget::Request(request(8)));
    assert_eq!(done.bytes.len(), CHUNK_BYTES + 1);
}

#[test]
fn aggregate_memory_is_reserved_and_released_on_expiry() {
    let timeout = std::time::Duration::from_millis(1);
    let mut assembler = ChunkAssembler::with_limits(2, timeout, 6);
    let now = std::time::Instant::now();
    let first = ChunkFrame {
        target: ChunkTarget::Request(request(1)),
        transfer: 1,
        index: 0,
        total: 2,
        total_bytes: 4,
        data: vec![1; 2],
    };
    assembler.push(first, now).expect("first reservation");
    let second = ChunkFrame {
        target: ChunkTarget::Request(request(2)),
        transfer: 2,
        index: 0,
        total: 2,
        total_bytes: 4,
        data: vec![2; 2],
    };
    assert!(matches!(
        assembler.push(second.clone(), now),
        Err(ChunkError::Memory)
    ));
    let expired = assembler.expire(now + std::time::Duration::from_secs(1));
    assert_eq!(expired, vec![ChunkTarget::Request(request(1))]);
    assert!(
        assembler
            .push(second, now)
            .expect("the released budget accepts the second object")
            .is_none()
    );
}

#[test]
fn discarding_a_target_releases_its_reserved_budget() {
    let mut assembler = ChunkAssembler::with_limits(2, std::time::Duration::from_secs(1), 6);
    let now = std::time::Instant::now();
    let target = ChunkTarget::Request(request(4));
    assembler
        .push(
            ChunkFrame {
                target: target.clone(),
                transfer: 4,
                index: 0,
                total: 2,
                total_bytes: 4,
                data: vec![1; 2],
            },
            now,
        )
        .expect("first reservation");
    assert!(assembler.discard_target(&target));
    assert!(!assembler.discard_target(&target));
    assembler
        .push(
            ChunkFrame {
                target: ChunkTarget::Request(request(5)),
                transfer: 5,
                index: 0,
                total: 2,
                total_bytes: 4,
                data: vec![2; 2],
            },
            now,
        )
        .expect("the released budget accepts a different object");
}

#[test]
fn expired_partial_transfer_reports_its_target() {
    let mut assembler = ChunkAssembler::new(2, std::time::Duration::from_millis(1));
    let frames = split(
        ChunkTarget::Result(request(3)),
        3,
        &vec![1u8; CHUNK_BYTES + 1],
    )
    .expect("split");
    let now = std::time::Instant::now();
    assembler.push(frames[0].clone(), now).expect("first");
    let later = now + std::time::Duration::from_secs(1);
    let expired = assembler.expire(later);
    assert_eq!(expired, vec![ChunkTarget::Result(request(3))]);
}
