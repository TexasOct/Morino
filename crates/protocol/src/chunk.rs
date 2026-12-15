//! Bounded chunking for payloads larger than one frame.
//!
//! A single operation request, operation result, or subscription event can be
//! larger than the negotiated control-frame limit. A subscription snapshot is
//! carried as the result of its subscribe request, so it needs no separate
//! target. The sender keeps the object in its lane ordering, fragments its
//! serialized bytes into [`ChunkFrame`] values, and the receiver reassembles by
//! target. Chunks from different requests and subscriptions may interleave;
//! each target has independent ordering, total-length, and deadline checks.
mod codec;
use std::collections::HashMap;

pub use codec::{CHUNK_BACKEND_BYTES, decode_chunk, encode_chunk};
use serde::{Deserialize, Serialize};

use crate::{limits::Limits, operation::RequestId};

/// Largest raw byte slice carried by one binary chunk frame.
/// The encoded frame stays well below the control-frame limit.
pub const CHUNK_BYTES: usize = 64 * 1024;

/// Largest object this build will fragment or reassemble. This is independent
/// of the per-frame bound: a session snapshot may span many bulk-sized frames.
/// Workspace snapshots can exceed 64 MiB; leave 16 MiB of the unchanged
/// aggregate reservation budget available for other interleaved objects.
pub const MAX_CHUNKED_BYTES: u64 = 80 * 1024 * 1024;

/// Most fragments one transfer may contain. `split` stays well below this.
pub const MAX_CHUNKS: u32 = 4096;

/// Longest a partial object may wait for its remaining chunks.
pub const CHUNK_REASSEMBLY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Aggregate memory reserved by partial objects on one connection. One
/// object may use the full chunked-object ceiling, but a burst cannot reserve
/// `max_objects * MAX_CHUNKED_BYTES`.
pub const MAX_PARTIAL_BYTES: u64 = 96 * 1024 * 1024;

/// Which ordered lane a chunked object belongs to.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum ChunkTarget {
    /// One client-to-daemon operation request upload.
    Request(RequestId),
    /// A terminal operation result.
    Result(RequestId),
    /// One incremental subscription event.
    Event(u64),
}

/// One fragment of a serialized request, result, or event.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ChunkFrame {
    pub target: ChunkTarget,
    /// Sender-unique transfer identity; distinguishes two large events on one
    /// subscription without relying on the event's own revision.
    pub transfer: u64,
    /// Zero-based fragment index.
    pub index: u32,
    /// Exact number of fragments in this transfer.
    pub total: u32,
    /// Exact serialized object length, repeated on every fragment so a missing
    /// or invented fragment cannot silently change the object.
    pub total_bytes: u64,
    /// Raw serialized object bytes for this fragment.
    pub data: Vec<u8>,
}

/// A fully reassembled object.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reassembled {
    pub target: ChunkTarget,
    pub bytes: Vec<u8>,
}

/// Why a chunk transfer was rejected. These are protocol errors, not backend
/// outcomes; the caller turns a result error into an unknown outcome, and an
/// event error into a resync barrier.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChunkError {
    /// Index outside `0..total`.
    IndexOutOfRange { index: u32, total: u32 },
    /// `total` was zero or implied more fragments than the byte bound permits.
    InvalidTotal(u32),
    /// Fragment's total length disagreed with the first fragment.
    TotalBytesChanged { expected: u64, received: u64 },
    /// Object exceeded the reassembly ceiling.
    Oversized { total_bytes: u64, limit: u64 },
    /// Fragment sequence repeated, skipped, or arrived after completion.
    OutOfOrder { expected: u32, received: u32 },
    /// Fragment data would exceed the declared total.
    LengthMismatch { declared: u64, received: u64 },
    /// A transfer exceeded its deadline.
    TimedOut,
    /// A transfer held too many partially assembled objects.
    Backlog,
    /// The aggregate partial-object budget was exhausted.
    Memory,
}

impl std::fmt::Display for ChunkError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IndexOutOfRange { index, total } => {
                write!(formatter, "chunk index {index} is outside total {total}")
            }
            Self::InvalidTotal(total) => write!(formatter, "invalid chunk total {total}"),
            Self::TotalBytesChanged { expected, received } => write!(
                formatter,
                "chunk total changed from {expected} to {received} bytes"
            ),
            Self::Oversized { total_bytes, limit } => write!(
                formatter,
                "chunked object of {total_bytes} bytes exceeds the {limit} byte limit"
            ),
            Self::OutOfOrder { expected, received } => {
                write!(
                    formatter,
                    "chunk index {received} arrived before {expected}"
                )
            }
            Self::LengthMismatch { declared, received } => write!(
                formatter,
                "chunk data length {received} exceeds declared total {declared}"
            ),
            Self::TimedOut => formatter.write_str("chunked object timed out"),
            Self::Backlog => formatter.write_str("too many partial chunked objects"),
            Self::Memory => formatter.write_str("chunk partial-object memory budget exhausted"),
        }
    }
}

impl std::error::Error for ChunkError {}

/// Validate the frame envelope before accepting any data bytes.
pub fn validate_frame(frame: &ChunkFrame) -> Result<(), ChunkError> {
    if frame.total == 0 || frame.total > MAX_CHUNKS {
        return Err(ChunkError::InvalidTotal(frame.total));
    }
    if frame.index >= frame.total {
        return Err(ChunkError::IndexOutOfRange {
            index: frame.index,
            total: frame.total,
        });
    }
    if frame.total_bytes > MAX_CHUNKED_BYTES {
        return Err(ChunkError::Oversized {
            total_bytes: frame.total_bytes,
            limit: MAX_CHUNKED_BYTES,
        });
    }
    if frame.data.len() as u64 > frame.total_bytes {
        return Err(ChunkError::LengthMismatch {
            declared: frame.total_bytes,
            received: frame.data.len() as u64,
        });
    }
    Ok(())
}

/// A sender-side view of [`ChunkFrame`] for [`encode_chunk`].
/// The payload is borrowed so encoding needs only the final frame allocation.
/// Serde support is for reference tests, not the protocol-5 Chunk wire format.
#[derive(Debug, Serialize)]
pub struct ChunkFrameRef<'a> {
    pub target: &'a ChunkTarget,
    pub transfer: u64,
    pub index: u32,
    pub total: u32,
    pub total_bytes: u64,
    pub data: &'a [u8],
}

/// Validate one object, then yield ordered, borrowed fragments on demand.
/// No fragment data is allocated, including when the iterator is dropped early.
/// An empty object still produces one empty fragment, as in [`split`].
pub fn split_borrowed<'a>(
    target: &'a ChunkTarget,
    transfer: u64,
    bytes: &'a [u8],
) -> Result<impl ExactSizeIterator<Item = ChunkFrameRef<'a>> + std::iter::FusedIterator, ChunkError>
{
    if bytes.len() as u64 > MAX_CHUNKED_BYTES {
        return Err(ChunkError::Oversized {
            total_bytes: bytes.len() as u64,
            limit: MAX_CHUNKED_BYTES,
        });
    }
    let total = bytes.len().div_ceil(CHUNK_BYTES).max(1) as u32;
    Ok((0..total).map(move |index| {
        let start = index as usize * CHUNK_BYTES;
        let end = (start + CHUNK_BYTES).min(bytes.len());
        ChunkFrameRef {
            target,
            transfer,
            index,
            total,
            total_bytes: bytes.len() as u64,
            data: &bytes[start..end],
        }
    }))
}

/// Collect owned fragments. Streaming senders should use [`split_borrowed`]
/// instead of retaining another complete copy of the serialized object.
pub fn split(
    target: ChunkTarget,
    transfer: u64,
    bytes: &[u8],
) -> Result<Vec<ChunkFrame>, ChunkError> {
    Ok(split_borrowed(&target, transfer, bytes)?
        .map(|frame| ChunkFrame {
            target: frame.target.clone(),
            transfer: frame.transfer,
            index: frame.index,
            total: frame.total,
            total_bytes: frame.total_bytes,
            data: frame.data.to_vec(),
        })
        .collect())
}

#[derive(Debug)]
struct Partial {
    total: u32,
    total_bytes: u64,
    next: u32,
    bytes: Vec<u8>,
    deadline: std::time::Instant,
}

/// Receiver-side bounded reassembly. One assembler belongs to one connection
/// reader; timeouts are checked on every push and by an explicit `expire`.
#[derive(Debug)]
pub struct ChunkAssembler {
    partial: HashMap<(ChunkTarget, u64), Partial>,
    max_objects: usize,
    timeout: std::time::Duration,
    max_bytes: u64,
    max_object_bytes: u64,
    reserved_bytes: u64,
    next_deadline_check: std::time::Instant,
}

impl ChunkAssembler {
    pub fn new(max_objects: usize, timeout: std::time::Duration) -> Self {
        Self::with_limits(max_objects, timeout, MAX_PARTIAL_BYTES)
    }

    /// Honor the object ceiling agreed during the connection handshake while
    /// retaining the bounded aggregate reservation across interleaved targets.
    pub fn for_connection(
        max_objects: usize,
        timeout: std::time::Duration,
        limits: &Limits,
    ) -> Self {
        let mut assembler = Self::new(max_objects, timeout);
        assembler.max_object_bytes = u64::from(limits.max_chunked_bytes).min(MAX_CHUNKED_BYTES);
        assembler
    }

    /// Construct an assembler with an explicit aggregate byte budget. The
    /// production paths use [`MAX_PARTIAL_BYTES`]; tests use smaller budgets to
    /// prove the reservation is released without allocating megabytes.
    pub fn with_limits(max_objects: usize, timeout: std::time::Duration, max_bytes: u64) -> Self {
        Self {
            partial: HashMap::new(),
            max_objects,
            timeout,
            max_bytes,
            max_object_bytes: MAX_CHUNKED_BYTES,
            reserved_bytes: 0,
            next_deadline_check: std::time::Instant::now(),
        }
    }

    /// Whether no partial chunked transfers are waiting for completion.
    pub fn is_empty(&self) -> bool {
        self.partial.is_empty()
    }

    /// Drop expired transfers. Returns the targets that were abandoned so the
    /// caller can turn a result into an unknown outcome or an event into a
    /// resync barrier.
    pub fn expire(&mut self, now: std::time::Instant) -> Vec<ChunkTarget> {
        if now < self.next_deadline_check {
            return Vec::new();
        }
        self.next_deadline_check = now + std::time::Duration::from_millis(50);
        let expired: Vec<_> = self
            .partial
            .iter()
            .filter(|(_, partial)| partial.deadline <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in &expired {
            if let Some(partial) = self.partial.remove(key) {
                self.reserved_bytes = self.reserved_bytes.saturating_sub(partial.total_bytes);
            }
        }
        expired.into_iter().map(|(target, _)| target).collect()
    }

    /// Discard every partial object for `target`, for example when the owner
    /// cancels the operation or a subscription goes away. Returns whether any
    /// bytes were released.
    pub fn discard_target(&mut self, target: &ChunkTarget) -> bool {
        let keys: Vec<_> = self
            .partial
            .keys()
            .filter(|(key_target, _)| key_target == target)
            .cloned()
            .collect();
        for key in &keys {
            if let Some(partial) = self.partial.remove(key) {
                self.reserved_bytes = self.reserved_bytes.saturating_sub(partial.total_bytes);
            }
        }
        !keys.is_empty()
    }

    pub fn push(
        &mut self,
        frame: ChunkFrame,
        now: std::time::Instant,
    ) -> Result<Option<Reassembled>, ChunkError> {
        validate_frame(&frame)?;
        if frame.total_bytes > self.max_object_bytes {
            return Err(ChunkError::Oversized {
                total_bytes: frame.total_bytes,
                limit: self.max_object_bytes,
            });
        }
        let key = (frame.target.clone(), frame.transfer);
        if frame.index == 0 && !self.partial.contains_key(&key) {
            if self.partial.len() >= self.max_objects {
                return Err(ChunkError::Backlog);
            }
            if self.reserved_bytes.saturating_add(frame.total_bytes) > self.max_bytes {
                return Err(ChunkError::Memory);
            }
            self.reserved_bytes += frame.total_bytes;
            self.partial.insert(
                key.clone(),
                Partial {
                    total: frame.total,
                    total_bytes: frame.total_bytes,
                    next: 0,
                    bytes: Vec::with_capacity(frame.total_bytes as usize),
                    deadline: now + self.timeout,
                },
            );
        }
        let Some(entry) = self.partial.get(&key) else {
            return Err(ChunkError::OutOfOrder {
                expected: 0,
                received: frame.index,
            });
        };
        if entry.total != frame.total || entry.total_bytes != frame.total_bytes {
            let error = ChunkError::TotalBytesChanged {
                expected: entry.total_bytes,
                received: frame.total_bytes,
            };
            return self.discard_with(&key, error);
        }
        if frame.index != entry.next {
            let error = ChunkError::OutOfOrder {
                expected: entry.next,
                received: frame.index,
            };
            return self.discard_with(&key, error);
        }
        let received = entry.bytes.len() as u64 + frame.data.len() as u64;
        if received > entry.total_bytes {
            let error = ChunkError::LengthMismatch {
                declared: entry.total_bytes,
                received,
            };
            return self.discard_with(&key, error);
        }
        let complete = entry.next + 1 == entry.total;
        if complete && received != entry.total_bytes {
            let error = ChunkError::LengthMismatch {
                declared: entry.total_bytes,
                received,
            };
            return self.discard_with(&key, error);
        }
        let entry = self
            .partial
            .get_mut(&key)
            .expect("the entry was present above");
        entry.bytes.extend_from_slice(&frame.data);
        entry.next += 1;
        entry.deadline = now + self.timeout;
        if !complete {
            return Ok(None);
        }
        let entry = self.partial.remove(&key).expect("present above");
        self.reserved_bytes = self.reserved_bytes.saturating_sub(entry.total_bytes);
        Ok(Some(Reassembled {
            target: frame.target,
            bytes: entry.bytes,
        }))
    }

    fn discard_with(
        &mut self,
        key: &(ChunkTarget, u64),
        error: ChunkError,
    ) -> Result<Option<Reassembled>, ChunkError> {
        if let Some(entry) = self.partial.remove(key) {
            self.reserved_bytes = self.reserved_bytes.saturating_sub(entry.total_bytes);
        }
        Err(error)
    }
}

#[cfg(test)]
mod tests;
