//! Fragments of one history page on the ordered business lane.
//!
//! The lane fixes the backend and epoch, so a sequence identifies a pending
//! request. Offsets start at zero; an empty fragment ends the page. There is no
//! announced size; frame size and total streamed bytes are hard-bounded.
use crate::{
    chunk::CHUNK_BYTES,
    codec::CodecError,
    frame::{ChannelId, FrameHeader, FrameKind, HEADER_BYTES},
    limits::Limits,
};

/// Hard wire safety cap for one streamed history page, independent of
/// negotiated `max_chunked_bytes`.
pub const MAX_HISTORY_PAGE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryData<'a> {
    pub sequence: u64,
    pub offset: u64,
    pub bytes: &'a [u8],
}

impl<'a> HistoryData<'a> {
    const PREFIX_BYTES: usize = 16;

    pub fn fragment_capacity(limits: &Limits, channel: ChannelId) -> usize {
        (limits.frame_limit(channel) as usize)
            .saturating_sub(Self::PREFIX_BYTES)
            .min(CHUNK_BYTES)
    }

    pub fn encode(self, channel: ChannelId, limits: &Limits) -> Result<Vec<u8>, CodecError> {
        if self.bytes.len() > Self::fragment_capacity(limits, channel) {
            return Err(CodecError::FrameTooLarge {
                length: u32::try_from(self.bytes.len().saturating_add(Self::PREFIX_BYTES))
                    .unwrap_or(u32::MAX),
                limit: (Self::fragment_capacity(limits, channel) + Self::PREFIX_BYTES) as u32,
            });
        }
        let payload_len = Self::PREFIX_BYTES + self.bytes.len();
        let length = u32::try_from(payload_len).map_err(|_| CodecError::PayloadTooLong {
            length: payload_len,
        })?;
        let header = FrameHeader::new(FrameKind::HistoryData, channel, length);
        header.check_length(limits)?;
        let mut frame = Vec::with_capacity(HEADER_BYTES + payload_len);
        frame.extend_from_slice(&header.encode());
        frame.extend_from_slice(&self.sequence.to_le_bytes());
        frame.extend_from_slice(&self.offset.to_le_bytes());
        frame.extend_from_slice(self.bytes);
        Ok(frame)
    }

    pub fn decode(payload: &'a [u8]) -> Option<Self> {
        let (prefix, bytes) = payload.split_at_checked(Self::PREFIX_BYTES)?;
        if bytes.len() > CHUNK_BYTES {
            return None;
        }
        Some(Self {
            sequence: u64::from_le_bytes(prefix[..8].try_into().ok()?),
            offset: u64::from_le_bytes(prefix[8..].try_into().ok()?),
            bytes,
        })
    }
}
