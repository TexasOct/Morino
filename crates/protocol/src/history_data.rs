//! Fragments of one history page on the ordered business lane.
//!
//! The lane fixes the backend and epoch, so a sequence identifies a pending
//! request. Offsets start at zero; an empty fragment ends the page. There is no
//! announced size or logical-object byte limit. Only frame size is bounded.
use crate::{
    chunk::CHUNK_BYTES,
    codec::{CodecError, encode_payload},
    frame::{ChannelId, FrameKind},
    limits::Limits,
};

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
        let mut payload = Vec::with_capacity(Self::PREFIX_BYTES + self.bytes.len());
        payload.extend_from_slice(&self.sequence.to_le_bytes());
        payload.extend_from_slice(&self.offset.to_le_bytes());
        payload.extend_from_slice(self.bytes);
        encode_payload(FrameKind::HistoryData, channel, &payload, limits)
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
