//! Protocol 5 Chunk payload: tag:u8, transfer:u64, index:u32, total:u32,
//! total_bytes:u64, data_len:u32, target, raw bytes (all integers big-endian).
//! Target tags 1/2 carry backend_len:u16, UTF-8 backend, epoch:u128,
//! sequence:u64; tag 3 carries subscription:u64. No trailing bytes are allowed.
use super::{CHUNK_BYTES, ChunkFrame, ChunkFrameRef, ChunkTarget, MAX_CHUNKED_BYTES, MAX_CHUNKS};
use crate::{
    codec::CodecError,
    frame::{ChannelId, FrameHeader, FrameKind, HEADER_BYTES},
    handshake::Epoch,
    limits::Limits,
    operation::RequestId,
};

/// Maximum UTF-8 bytes in a chunked request/result's backend identity.
/// This bounds target allocation independently of the negotiated frame limit.
pub const CHUNK_BACKEND_BYTES: usize = 1024;
const PREFIX_BYTES: usize = 29;

fn invalid() -> CodecError {
    CodecError::InvalidChunk
}

fn validate(index: u32, total: u32, total_bytes: u64, data_len: usize) -> Result<(), CodecError> {
    if total == 0
        || total > MAX_CHUNKS
        || index >= total
        || data_len > CHUNK_BYTES
        || data_len as u64 > total_bytes
    {
        return Err(invalid());
    }
    Ok(())
}

/// Encode a borrowed fragment directly into one exactly sized binary frame.
/// The complete business object remains JSON; only its Chunk envelope is binary.
pub fn encode_chunk(chunk: &ChunkFrameRef<'_>, limits: &Limits) -> Result<Vec<u8>, CodecError> {
    validate(
        chunk.index,
        chunk.total,
        chunk.total_bytes,
        chunk.data.len(),
    )?;
    if chunk.total_bytes > MAX_CHUNKED_BYTES.min(u64::from(limits.max_chunked_bytes)) {
        return Err(invalid());
    }
    let (tag, id, target_len) = match chunk.target {
        ChunkTarget::Request(id) | ChunkTarget::Result(id) => {
            if id.backend.len() > CHUNK_BACKEND_BYTES {
                return Err(invalid());
            }
            let tag = if matches!(chunk.target, ChunkTarget::Request(_)) {
                1
            } else {
                2
            };
            (tag, Some(id), 2 + id.backend.len() + 16 + 8)
        }
        ChunkTarget::Event(_) => (3, None, 8),
    };
    // Both variable fields have already been bounded, before allocating.
    let length = (PREFIX_BYTES + target_len + chunk.data.len()) as u32;
    let header = FrameHeader::new(FrameKind::Chunk, ChannelId::CONTROL, length);
    header.check_length(limits)?;
    let mut frame = Vec::with_capacity(HEADER_BYTES + length as usize);
    frame.extend_from_slice(&header.encode());
    frame.push(tag);
    frame.extend_from_slice(&chunk.transfer.to_be_bytes());
    frame.extend_from_slice(&chunk.index.to_be_bytes());
    frame.extend_from_slice(&chunk.total.to_be_bytes());
    frame.extend_from_slice(&chunk.total_bytes.to_be_bytes());
    frame.extend_from_slice(&(chunk.data.len() as u32).to_be_bytes());
    if let Some(id) = id {
        frame.extend_from_slice(&(id.backend.len() as u16).to_be_bytes());
        frame.extend_from_slice(id.backend.as_bytes());
        frame.extend_from_slice(&id.epoch.0.to_be_bytes());
        frame.extend_from_slice(&id.sequence.to_be_bytes());
    } else if let ChunkTarget::Event(subscription) = chunk.target {
        frame.extend_from_slice(&subscription.to_be_bytes());
    }
    frame.extend_from_slice(chunk.data);
    Ok(frame)
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], CodecError> {
        let bytes = self.0.get(..len).ok_or_else(invalid)?;
        self.0 = &self.0[len..];
        Ok(bytes)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], CodecError> {
        self.take(N)?.try_into().map_err(|_| invalid())
    }
}

/// Decode an already frame-validated Chunk payload. All lengths, UTF-8 and
/// fragment bounds are checked before allocating either owned field. Object
/// ceilings remain the assembler's target-scoped check (before reserving the
/// object), preserving typed Oversized refusals rather than closing the lane.
/// Callers must first validate framing, version and frame length with
/// `decode_payload`, then dispatch only `FrameKind::Chunk` payloads here.
pub fn decode_chunk(payload: &[u8], limits: &Limits) -> Result<ChunkFrame, CodecError> {
    if payload.len() > limits.max_control_frame as usize {
        return Err(CodecError::FrameTooLarge {
            length: u32::try_from(payload.len()).map_err(|_| CodecError::PayloadTooLong {
                length: payload.len(),
            })?,
            limit: limits.max_control_frame,
        });
    }
    let mut cursor = Cursor(payload);
    let tag = cursor.array::<1>()?[0];
    let transfer = u64::from_be_bytes(cursor.array()?);
    let index = u32::from_be_bytes(cursor.array()?);
    let total = u32::from_be_bytes(cursor.array()?);
    let total_bytes = u64::from_be_bytes(cursor.array()?);
    let data_len = u32::from_be_bytes(cursor.array()?) as usize;
    validate(index, total, total_bytes, data_len)?;
    // Borrow target fields until the entire envelope has passed validation.
    let mut request = None;
    let mut subscription = 0;
    match tag {
        1 | 2 => {
            let backend_len = u16::from_be_bytes(cursor.array()?) as usize;
            if backend_len > CHUNK_BACKEND_BYTES {
                return Err(invalid());
            }
            let backend = std::str::from_utf8(cursor.take(backend_len)?).map_err(|_| invalid())?;
            let epoch = u128::from_be_bytes(cursor.array()?);
            let sequence = u64::from_be_bytes(cursor.array()?);
            request = Some((backend, epoch, sequence));
        }
        3 => subscription = u64::from_be_bytes(cursor.array()?),
        _ => return Err(invalid()),
    }
    let data = cursor.take(data_len)?;
    if !cursor.0.is_empty() {
        return Err(invalid());
    }
    let target = if let Some((backend, epoch, sequence)) = request {
        let id = RequestId::new(backend, Epoch(epoch), sequence);
        if tag == 1 {
            ChunkTarget::Request(id)
        } else {
            ChunkTarget::Result(id)
        }
    } else {
        ChunkTarget::Event(subscription)
    };
    Ok(ChunkFrame {
        target,
        transfer,
        index,
        total,
        total_bytes,
        data: data.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::decode_payload;

    fn frame(target: &ChunkTarget) -> ChunkFrameRef<'_> {
        ChunkFrameRef {
            target,
            transfer: u64::MAX,
            index: 0,
            total: 1,
            total_bytes: 4,
            data: &[0, 127, 128, 255],
        }
    }

    #[test]
    fn binary_chunks_roundtrip_all_targets_without_numeric_byte_arrays() {
        let limits = Limits::default();
        let id = RequestId::new("后端", Epoch(u128::MAX), u64::MAX);
        for target in [
            ChunkTarget::Request(id.clone()),
            ChunkTarget::Result(id),
            ChunkTarget::Event(u64::MAX),
        ] {
            let original = frame(&target);
            let encoded = encode_chunk(&original, &limits).unwrap();
            let (header, payload) = decode_payload(&encoded, &limits).unwrap();
            assert_eq!(header.kind, FrameKind::Chunk);
            assert_eq!(header.channel, ChannelId::CONTROL);
            let decoded = decode_chunk(payload, &limits).unwrap();
            assert_eq!(decoded.target, target);
            assert_eq!(decoded.transfer, u64::MAX);
            assert_eq!(decoded.data, original.data);
            assert_eq!(&encoded[encoded.len() - 4..], original.data);
            assert_eq!(encoded.len(), encoded.capacity());
            for length in 0..payload.len() {
                assert!(
                    decode_chunk(&payload[..length], &limits).is_err(),
                    "truncated at {length}"
                );
            }
            let mut trailing = payload.to_vec();
            trailing.push(0);
            assert!(decode_chunk(&trailing, &limits).is_err());
        }
    }

    #[test]
    fn binary_chunk_layout_is_fixed_big_endian() {
        let target = ChunkTarget::Event(9);
        let chunk = ChunkFrameRef {
            target: &target,
            transfer: 2,
            index: 0,
            total: 1,
            total_bytes: 1,
            data: &[255],
        };
        let encoded = encode_chunk(&chunk, &Limits::default()).unwrap();
        let mut expected = vec![3];
        expected.extend_from_slice(&2u64.to_be_bytes());
        expected.extend_from_slice(&0u32.to_be_bytes());
        expected.extend_from_slice(&1u32.to_be_bytes());
        expected.extend_from_slice(&1u64.to_be_bytes());
        expected.extend_from_slice(&1u32.to_be_bytes());
        expected.extend_from_slice(&9u64.to_be_bytes());
        expected.push(255);
        assert_eq!(&encoded[HEADER_BYTES..], expected);
    }

    #[test]
    fn binary_chunk_rejects_malformed_lengths_targets_and_negotiated_limits() {
        let limits = Limits::default();
        let target = ChunkTarget::Request(RequestId::new("b", Epoch(1), 1));
        let encoded = encode_chunk(&frame(&target), &limits).unwrap();
        let payload = &encoded[HEADER_BYTES..];
        for (offset, bytes) in [
            (0, vec![0]),
            (9, 1u32.to_be_bytes().to_vec()), // index == total
            (13, 0u32.to_be_bytes().to_vec()),
            (13, (MAX_CHUNKS + 1).to_be_bytes().to_vec()),
            (25, ((CHUNK_BYTES + 1) as u32).to_be_bytes().to_vec()),
            (
                29,
                ((CHUNK_BACKEND_BYTES + 1) as u16).to_be_bytes().to_vec(),
            ),
            (31, vec![255]), // invalid backend UTF-8
        ] {
            let mut bad = payload.to_vec();
            bad[offset..offset + bytes.len()].copy_from_slice(&bytes);
            assert!(decode_chunk(&bad, &limits).is_err(), "field at {offset}");
        }
        let small = Limits {
            max_chunked_bytes: 3,
            ..limits
        };
        let decoded = decode_chunk(payload, &small).unwrap();
        let mut assembler = super::super::ChunkAssembler::for_connection(
            1,
            super::super::CHUNK_REASSEMBLY_TIMEOUT,
            &small,
        );
        assert!(matches!(
            assembler.push(decoded, std::time::Instant::now()),
            Err(super::super::ChunkError::Oversized {
                total_bytes: 4,
                limit: 3
            })
        ));
        assert!(encode_chunk(&frame(&target), &small).is_err());
        let small = Limits {
            max_control_frame: 8,
            ..limits
        };
        assert!(decode_chunk(payload, &small).is_err());
        assert!(encode_chunk(&frame(&target), &small).is_err());
        // A legacy JSON Chunk is not accepted under version 5.
        assert!(decode_chunk(br#"{"data":[1,2,3]}"#, &limits).is_err());
        let mut old = encoded.clone();
        old[..2].copy_from_slice(&4u16.to_be_bytes());
        assert!(matches!(
            decode_payload(&old, &limits),
            Err(CodecError::UnsupportedVersion { received: 4, .. })
        ));
    }

    #[test]
    fn oversized_global_declaration_is_a_scoped_failure_without_object_reservation() {
        let limits = Limits::default();
        let target = ChunkTarget::Request(RequestId::new("b", Epoch(1), 1));
        let encoded = encode_chunk(&frame(&target), &limits).unwrap();
        let mut payload = encoded[HEADER_BYTES..].to_vec();
        payload[17..25].copy_from_slice(&(MAX_CHUNKED_BYTES + 1).to_be_bytes());
        let decoded = decode_chunk(&payload, &limits).expect("bounded envelope is valid");
        let mut assembler = super::super::ChunkAssembler::for_connection(
            1,
            super::super::CHUNK_REASSEMBLY_TIMEOUT,
            &limits,
        );
        assert!(matches!(
            assembler.push(decoded, std::time::Instant::now()),
            Err(super::super::ChunkError::Oversized { total_bytes, limit })
                if total_bytes == MAX_CHUNKED_BYTES + 1 && limit == MAX_CHUNKED_BYTES
        ));
        // No partial object was admitted: a subsequent valid transfer can complete.
        let valid = decode_chunk(&encoded[HEADER_BYTES..], &limits).unwrap();
        let completed = assembler
            .push(valid, std::time::Instant::now())
            .unwrap()
            .unwrap();
        assert_eq!(completed.target, target);
        assert_eq!(completed.bytes, [0, 127, 128, 255]);
    }

    #[test]
    fn binary_chunk_bounds_empty_and_maximum_fields_before_allocation() {
        let limits = Limits::default();
        let target =
            ChunkTarget::Result(RequestId::new("b".repeat(CHUNK_BACKEND_BYTES), Epoch(0), 0));
        for data in [Vec::new(), vec![255; CHUNK_BYTES]] {
            let fragment = ChunkFrameRef {
                target: &target,
                transfer: 0,
                index: 0,
                total: 1,
                total_bytes: data.len() as u64,
                data: &data,
            };
            let encoded = encode_chunk(&fragment, &limits).unwrap();
            let (_, payload) = decode_payload(&encoded, &limits).unwrap();
            assert_eq!(decode_chunk(payload, &limits).unwrap().data, data);
        }
        let target = ChunkTarget::Request(RequestId::new(
            "b".repeat(CHUNK_BACKEND_BYTES + 1),
            Epoch(0),
            0,
        ));
        assert!(encode_chunk(&frame(&target), &limits).is_err());
        let data = vec![0; CHUNK_BYTES + 1];
        let fragment = ChunkFrameRef {
            data: &data,
            total_bytes: data.len() as u64,
            ..frame(&target)
        };
        assert!(encode_chunk(&fragment, &limits).is_err());
    }
}
