use std::time::Instant;

use super::{request, *};
use crate::{
    chunk::codec::{decode_chunk, encode_chunk},
    codec::decode_payload,
    limits::Limits,
};

#[test]
fn borrowed_fragments_roundtrip_binary_bytes_at_every_boundary() {
    let targets = [
        ChunkTarget::Request(request(1)),
        ChunkTarget::Result(request(2)),
        ChunkTarget::Event(3),
    ];
    for target in targets {
        for length in [
            0,
            1,
            CHUNK_BYTES - 1,
            CHUNK_BYTES,
            CHUNK_BYTES + 1,
            3 * CHUNK_BYTES + 7,
        ] {
            let bytes: Vec<u8> = (0..=255).cycle().take(length).collect();
            let mut fragments = split_borrowed(&target, 7, &bytes).expect("borrowed fragments");
            let total = length.div_ceil(CHUNK_BYTES).max(1);
            assert_eq!(fragments.len(), total);
            for index in 0..total {
                let fragment = fragments.next().expect("the next fragment");
                let start = index * CHUNK_BYTES;
                let end = (start + CHUNK_BYTES).min(length);
                let owned = ChunkFrame {
                    target: target.clone(),
                    transfer: 7,
                    index: index as u32,
                    total: total as u32,
                    total_bytes: length as u64,
                    data: bytes[start..end].to_vec(),
                };
                let frame =
                    encode_chunk(&fragment, &Limits::default()).expect("a borrowed binary frame");
                let (_, payload) = decode_payload(&frame, &Limits::default()).expect("frame");
                let decoded = decode_chunk(payload, &Limits::default()).expect("binary chunk");
                assert_eq!(decoded, owned);
                assert_eq!(fragment.data.as_ptr(), bytes[start..end].as_ptr());
                assert!(std::ptr::eq(fragment.target, &target));
                assert_eq!(fragments.len(), total - index - 1);
            }
            assert!(fragments.next().is_none());
            assert!(fragments.next().is_none());
        }
    }
}

#[test]
fn a_partial_borrowed_transfer_roundtrips_through_the_existing_assembler() {
    let target = ChunkTarget::Event(9);
    let bytes = vec![255; 3 * CHUNK_BYTES + 7];
    let mut assembler = ChunkAssembler::new(1, CHUNK_REASSEMBLY_TIMEOUT);
    let now = Instant::now();
    let mut fragments = split_borrowed(&target, 4, &bytes).expect("fragments");
    let first = fragments.next().expect("first fragment");
    assert_eq!(first.data.as_ptr(), bytes.as_ptr());
    // Stop an earlier transfer without materializing any remaining fragments.
    let encoded = encode_chunk(&first, &Limits::default()).expect("first frame");
    let (_, payload) = decode_payload(&encoded, &Limits::default()).expect("first frame");
    let decoded = decode_chunk(payload, &Limits::default()).expect("first decode");
    assert!(
        assembler
            .push(decoded, now)
            .expect("partial object")
            .is_none()
    );
    assert!(assembler.discard_target(&target));

    let mut reassembled = None;
    for fragment in split_borrowed(&target, 5, &bytes).expect("retry fragments") {
        let frame = encode_chunk(&fragment, &Limits::default()).expect("frame");
        let (_, payload) = decode_payload(&frame, &Limits::default()).expect("frame");
        let decoded = decode_chunk(payload, &Limits::default()).expect("decode");
        reassembled = assembler.push(decoded, now).expect("reassembly");
    }
    let reassembled = reassembled.expect("complete object");
    assert_eq!(reassembled.target, target);
    assert_eq!(reassembled.bytes, bytes);
}

#[test]
fn borrowed_splitting_checks_the_object_limit_before_sending_any_fragment() {
    let target = ChunkTarget::Event(1);
    let mut bytes = vec![0; MAX_CHUNKED_BYTES as usize];
    {
        let mut fragments = split_borrowed(&target, 1, &bytes).expect("the maximum object");
        assert_eq!(fragments.len(), bytes.len().div_ceil(CHUNK_BYTES));
        let first = fragments.next().expect("first fragment");
        assert_eq!(first.total_bytes, MAX_CHUNKED_BYTES);
        assert_eq!(first.data.as_ptr(), bytes.as_ptr());
    }
    bytes.push(0);
    assert!(matches!(
        split_borrowed(&target, 2, &bytes),
        Err(ChunkError::Oversized { total_bytes, limit })
            if total_bytes == MAX_CHUNKED_BYTES + 1 && limit == MAX_CHUNKED_BYTES
    ));
    assert!(matches!(
        split(target, 2, &bytes),
        Err(ChunkError::Oversized { .. })
    ));
}
