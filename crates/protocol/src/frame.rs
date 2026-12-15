//! Fixed frame header and multiplexing lanes.
//!
//! Every frame on the wire starts with [`HEADER_BYTES`] bytes:
//!
//! | Offset | Size | Field |
//! | --- | --- | --- |
//! | 0 | 2 | protocol version, big endian |
//! | 2 | 1 | frame kind |
//! | 3 | 1 | reserved flags, zero on encode |
//! | 4 | 4 | channel id, big endian |
//! | 8 | 4 | payload length, big endian |
//!
//! The header is fixed-width binary so a future payload codec does not change
//! stream framing. `length` bounds the payload that follows the header.
use crate::{
    codec::CodecError,
    limits::Limits,
    version::{MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, compatible},
};

/// Size of the fixed frame header on the wire.
pub const HEADER_BYTES: usize = 12;

/// Logical multiplexing lane.
///
/// Channel zero carries the handshake and keepalive frames. Operation frames may
/// use any channel; a dedicated channel is how bulk transfers stay off the
/// control lane.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub struct ChannelId(u32);

impl ChannelId {
    /// The single control lane.
    pub const CONTROL: Self = Self(0);

    /// Wrap a raw channel number.
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Raw channel number.
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Whether this is the control lane.
    pub const fn is_control(self) -> bool {
        self.0 == 0
    }
}

/// What the payload of a frame carries.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    /// Client opens the connection: version, identity, limits.
    Hello = 1,
    /// Server accepts: identity, epoch, limits.
    Ready = 2,
    /// Server refuses before any operation frame.
    Refuse = 3,
    /// A typed request for one operation.
    Request = 4,
    /// A typed result for one request.
    Result = 5,
    /// Cancellation of one request.
    Cancel = 6,
    /// A subscription request for one resource set.
    Subscribe = 7,
    /// A snapshot handoff carrying a replay cursor.
    Snapshot = 8,
    /// One event with sequence and cursor.
    Event = 9,
    /// An instruction to discard a cursor and resynchronize.
    Resync = 10,
    /// Liveness probe.
    Ping = 11,
    /// Liveness answer.
    Pong = 12,
    /// One bounded fragment of an oversized request, result, or event.
    Chunk = 13,
    OutputBind = 14,
    OutputReady = 15,
    OutputData = 16,
    OutputConsumed = 17,
    OutputGap = 18,
    OutputMetadata = 19,
    OutputEnd = 20,
    OutputError = 21,
    /// Grant-authorized terminal input on the dedicated duplex lane.
    InputData = 22,
    /// Original input's PTY-write result, independent of output credit.
    InputResult = 23,
    /// A fragment of a count-bounded history page response.
    HistoryData = 24,
}

impl FrameKind {
    /// Stable wire code.
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// Decode a wire code, rejecting values this version does not define.
    pub const fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::Hello,
            2 => Self::Ready,
            3 => Self::Refuse,
            4 => Self::Request,
            5 => Self::Result,
            6 => Self::Cancel,
            7 => Self::Subscribe,
            8 => Self::Snapshot,
            9 => Self::Event,
            10 => Self::Resync,
            11 => Self::Ping,
            12 => Self::Pong,
            13 => Self::Chunk,
            14 => Self::OutputBind,
            15 => Self::OutputReady,
            16 => Self::OutputData,
            17 => Self::OutputConsumed,
            18 => Self::OutputGap,
            19 => Self::OutputMetadata,
            20 => Self::OutputEnd,
            21 => Self::OutputError,
            22 => Self::InputData,
            23 => Self::InputResult,
            24 => Self::HistoryData,
            _ => return None,
        })
    }

    /// Handshake frames, valid only before the first operation frame.
    pub const fn is_handshake(self) -> bool {
        matches!(self, Self::Hello | Self::Ready | Self::Refuse)
    }

    /// Liveness frames.
    pub const fn is_keepalive(self) -> bool {
        matches!(self, Self::Ping | Self::Pong)
    }

    /// Dedicated PTY output connection messages.
    pub const fn is_output(self) -> bool {
        matches!(
            self,
            Self::OutputBind
                | Self::OutputReady
                | Self::OutputData
                | Self::OutputConsumed
                | Self::OutputGap
                | Self::OutputMetadata
                | Self::OutputEnd
                | Self::OutputError
                | Self::InputData
                | Self::InputResult
        )
    }

    /// Frames that belong on the control lane only.
    pub const fn is_control(self) -> bool {
        self.is_handshake() || self.is_keepalive() || self.is_output()
    }
}

/// Parsed frame header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FrameHeader {
    /// Protocol version the sender used.
    pub version: u16,
    /// Payload interpretation.
    pub kind: FrameKind,
    /// Multiplexing lane.
    pub channel: ChannelId,
    /// Payload length in bytes.
    pub length: u32,
}

impl FrameHeader {
    /// Build a header for this build's version.
    pub const fn new(kind: FrameKind, channel: ChannelId, length: u32) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            kind,
            channel,
            length,
        }
    }

    /// Encode the fixed header.
    pub fn encode(self) -> [u8; HEADER_BYTES] {
        let mut bytes = [0u8; HEADER_BYTES];
        bytes[0..2].copy_from_slice(&self.version.to_be_bytes());
        bytes[2] = self.kind.code();
        bytes[3] = 0;
        bytes[4..8].copy_from_slice(&self.channel.get().to_be_bytes());
        bytes[8..12].copy_from_slice(&self.length.to_be_bytes());
        bytes
    }

    /// Decode a fixed header, rejecting a version, flag, or kind this build
    /// cannot interpret and control frames on a stream lane.
    pub fn decode(bytes: &[u8]) -> Result<Self, CodecError> {
        if bytes.len() < HEADER_BYTES {
            return Err(CodecError::ShortHeader {
                received: bytes.len(),
            });
        }
        let version = u16::from_be_bytes([bytes[0], bytes[1]]);
        if !compatible(version) {
            return Err(CodecError::UnsupportedVersion {
                supported_min: MIN_PROTOCOL_VERSION,
                supported_max: PROTOCOL_VERSION,
                received: version,
            });
        }
        let kind = FrameKind::from_code(bytes[2]).ok_or(CodecError::UnknownKind(bytes[2]))?;
        if bytes[3] != 0 {
            return Err(CodecError::ReservedFlags(bytes[3]));
        }
        let channel = ChannelId::new(u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]));
        if kind.is_control() && !channel.is_control() {
            return Err(CodecError::MisplacedControlFrame { kind });
        }
        let length = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        Ok(Self {
            version,
            kind,
            channel,
            length,
        })
    }

    /// The payload limit for this frame's channel.
    pub fn payload_limit(self, limits: &Limits) -> u32 {
        limits.frame_limit(self.channel)
    }

    /// Refuse a payload longer than the negotiated limit for its channel.
    pub fn check_length(self, limits: &Limits) -> Result<(), CodecError> {
        let limit = self.payload_limit(limits);
        if self.length > limit {
            return Err(CodecError::FrameTooLarge {
                length: self.length,
                limit,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrips_for_every_kind() {
        for code in 1..=FrameKind::HistoryData as u8 {
            let kind = FrameKind::from_code(code).expect("defined kind");
            let channel = if kind.is_control() {
                ChannelId::CONTROL
            } else {
                ChannelId::new(3)
            };
            let header = FrameHeader::new(kind, channel, 17);
            let bytes = header.encode();

            assert_eq!(FrameHeader::decode(&bytes).expect("decode"), header);
        }
    }

    #[test]
    fn control_frames_require_the_control_lane() {
        let hello = FrameHeader::new(FrameKind::Hello, ChannelId::new(1), 0);
        assert!(matches!(
            FrameHeader::decode(&hello.encode()),
            Err(CodecError::MisplacedControlFrame {
                kind: FrameKind::Hello
            })
        ));

        let request = FrameHeader::new(FrameKind::Request, ChannelId::new(7), 0);
        assert_eq!(
            FrameHeader::decode(&request.encode()).expect("stream lane"),
            request
        );
    }

    #[test]
    fn short_input_is_refused() {
        assert!(matches!(
            FrameHeader::decode(&[0u8; HEADER_BYTES - 1]),
            Err(CodecError::ShortHeader { received }) if received == HEADER_BYTES - 1
        ));
    }

    #[test]
    fn unknown_version_is_refused() {
        let mut bytes = FrameHeader::new(FrameKind::Event, ChannelId::CONTROL, 0).encode();
        bytes[0..2].copy_from_slice(&(PROTOCOL_VERSION + 1).to_be_bytes());

        assert!(matches!(
            FrameHeader::decode(&bytes),
            Err(CodecError::UnsupportedVersion {
                received,
                ..
            }) if received == PROTOCOL_VERSION + 1
        ));
    }

    #[test]
    fn reserved_flags_and_unknown_kinds_are_refused() {
        let mut flags = FrameHeader::new(FrameKind::Event, ChannelId::CONTROL, 0).encode();
        flags[3] = 0b1;
        assert!(matches!(
            FrameHeader::decode(&flags),
            Err(CodecError::ReservedFlags(1))
        ));

        let mut kind = FrameHeader::new(FrameKind::Event, ChannelId::CONTROL, 0).encode();
        kind[2] = 99;
        assert!(matches!(
            FrameHeader::decode(&kind),
            Err(CodecError::UnknownKind(99))
        ));
    }

    #[test]
    fn payload_limit_is_chosen_by_lane() {
        let limits = Limits::default();
        let control = FrameHeader::new(
            FrameKind::Event,
            ChannelId::CONTROL,
            limits.max_control_frame,
        );
        let bulk = FrameHeader::new(
            FrameKind::Event,
            ChannelId::new(1),
            limits.max_control_frame,
        );

        assert_eq!(control.payload_limit(&limits), limits.max_control_frame);
        assert_eq!(bulk.payload_limit(&limits), limits.max_bulk_frame);
        assert!(control.check_length(&limits).is_ok());
        assert!(bulk.check_length(&limits).is_ok());

        let too_large = FrameHeader::new(
            FrameKind::Event,
            ChannelId::CONTROL,
            limits.max_control_frame + 1,
        );
        assert!(matches!(
            too_large.check_length(&limits),
            Err(CodecError::FrameTooLarge { .. })
        ));
    }

    #[test]
    fn empty_payload_is_a_valid_frame() {
        let header = FrameHeader::new(FrameKind::Ping, ChannelId::CONTROL, 0);
        assert_eq!(
            FrameHeader::decode(&header.encode()).expect("decode"),
            header
        );
    }
}
