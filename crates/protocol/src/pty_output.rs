//! Bounded binary messages for a dedicated PTY output lane.
//!
//! Stream bytes are opaque, never JSON or UTF-8. The enclosing frame carries
//! the protocol version; every output message uses channel zero on its own
//! connection. Authorization and cursor state machines belong to the adapters.
use std::fmt;

use crate::{
    codec::{CodecError, decode_payload, encode_payload},
    frame::{ChannelId, FrameKind},
    limits::Limits,
};

pub const OUTPUT_DATA_BYTES: usize = 64 << 10;
/// One stop-and-wait input operation. A result never means child consumption.
pub const INPUT_DATA_BYTES: usize = 16 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum InputResult {
    Written = 0,
    NotAdmitted = 1,
    Failed = 2,
}
pub const OUTPUT_METADATA_BYTES: usize = 16 << 10;
pub const OUTPUT_PRELUDE_BYTES: usize = 1024;
pub const OUTPUT_CREDENTIAL_BYTES: usize = 512;
pub const OUTPUT_WINDOW_BYTES: u32 = 256 << 10;
pub const OUTPUT_GRANT_BYTES: usize = 32;
/// Largest message body, checked before a lane allocates its payload.
pub const OUTPUT_PAYLOAD_BYTES: u32 = (OUTPUT_DATA_BYTES + 16) as u32;

/// A short-lived, single-redemption capability. Debug never reveals its bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct OutputGrant(pub [u8; OUTPUT_GRANT_BYTES]);

impl fmt::Debug for OutputGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OutputGrant([REDACTED])")
    }
}

/// Stable errors with no peer-controlled detail or secret reflection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum OutputErrorCode {
    Unauthorized = 1,
    Expired = 2,
    Revoked = 3,
    InvalidCursor = 4,
    InvalidMessage = 5,
    ResourceLimit = 6,
    Stopping = 7,
}

/// One output-lane message. Metadata is a separately bounded wire-schema JSON
/// object; it never contains terminal output. Prelude bytes do not earn credit.
#[derive(Clone, PartialEq, Eq)]
pub enum OutputMessage {
    Bind {
        grant: OutputGrant,
        credential: Vec<u8>,
    },
    Ready {
        stream: u64,
        generation: u64,
        first: u64,
        next: u64,
        cursor: u64,
        window: u32,
        prelude: Vec<u8>,
    },
    Data {
        generation: u64,
        offset: u64,
        bytes: Vec<u8>,
    },
    Consumed {
        generation: u64,
        next: u64,
    },
    Gap {
        generation: u64,
        from: u64,
        next: u64,
        prelude: Vec<u8>,
    },
    Metadata(Vec<u8>),
    End {
        generation: u64,
        next: u64,
    },
    Error(OutputErrorCode),
    InputData {
        sequence: u64,
        bytes: Vec<u8>,
    },
    InputResult {
        sequence: u64,
        result: InputResult,
    },
}

impl fmt::Debug for OutputMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // No credentials, capabilities, metadata or PTY content in diagnostics.
        f.debug_struct("OutputMessage")
            .field("kind", &self.kind())
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub enum OutputCodecError {
    Frame(CodecError),
    InvalidMessage,
}

impl fmt::Display for OutputCodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(error) => write!(f, "output frame: {error}"),
            Self::InvalidMessage => f.write_str("invalid PTY output message"),
        }
    }
}
impl std::error::Error for OutputCodecError {}
impl From<CodecError> for OutputCodecError {
    fn from(error: CodecError) -> Self {
        Self::Frame(error)
    }
}

impl OutputMessage {
    pub const fn kind(&self) -> FrameKind {
        match self {
            Self::Bind { .. } => FrameKind::OutputBind,
            Self::Ready { .. } => FrameKind::OutputReady,
            Self::Data { .. } => FrameKind::OutputData,
            Self::Consumed { .. } => FrameKind::OutputConsumed,
            Self::Gap { .. } => FrameKind::OutputGap,
            Self::Metadata(_) => FrameKind::OutputMetadata,
            Self::End { .. } => FrameKind::OutputEnd,
            Self::Error(_) => FrameKind::OutputError,
            Self::InputData { .. } => FrameKind::InputData,
            Self::InputResult { .. } => FrameKind::InputResult,
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>, OutputCodecError> {
        let mut body = Vec::new();
        match self {
            Self::Bind { grant, credential } => {
                if credential.len() > OUTPUT_CREDENTIAL_BYTES {
                    return invalid();
                }
                body.extend_from_slice(&grant.0);
                body.extend_from_slice(credential);
            }
            Self::Ready {
                stream,
                generation,
                first,
                next,
                cursor,
                window,
                prelude,
            } => {
                if *stream == 0
                    || *generation == 0
                    || first > cursor
                    || cursor > next
                    || *window == 0
                    || *window > OUTPUT_WINDOW_BYTES
                    || prelude.len() > OUTPUT_PRELUDE_BYTES
                {
                    return invalid();
                }
                for value in [stream, generation, first, next, cursor] {
                    put_u64(&mut body, *value);
                }
                body.extend_from_slice(&window.to_be_bytes());
                body.extend_from_slice(prelude);
            }
            Self::Data {
                generation,
                offset,
                bytes,
            } => {
                if *generation == 0
                    || bytes.is_empty()
                    || bytes.len() > OUTPUT_DATA_BYTES
                    || offset.checked_add(bytes.len() as u64).is_none()
                {
                    return invalid();
                }
                put_u64(&mut body, *generation);
                put_u64(&mut body, *offset);
                body.extend_from_slice(bytes);
            }
            Self::Consumed { generation, next } | Self::End { generation, next } => {
                if *generation == 0 {
                    return invalid();
                }
                put_u64(&mut body, *generation);
                put_u64(&mut body, *next);
            }
            Self::Gap {
                generation,
                from,
                next,
                prelude,
            } => {
                if *generation == 0 || from >= next || prelude.len() > OUTPUT_PRELUDE_BYTES {
                    return invalid();
                }
                for value in [generation, from, next] {
                    put_u64(&mut body, *value);
                }
                body.extend_from_slice(prelude);
            }
            Self::Metadata(bytes) => {
                if bytes.is_empty() || bytes.len() > OUTPUT_METADATA_BYTES {
                    return invalid();
                }
                body.extend_from_slice(bytes);
            }
            Self::Error(code) => body.extend_from_slice(&(*code as u16).to_be_bytes()),
            Self::InputData { sequence, bytes } => {
                if *sequence == 0 || bytes.is_empty() || bytes.len() > INPUT_DATA_BYTES {
                    return invalid();
                }
                put_u64(&mut body, *sequence);
                body.extend_from_slice(bytes);
            }
            Self::InputResult { sequence, result } => {
                if *sequence == 0 {
                    return invalid();
                }
                put_u64(&mut body, *sequence);
                body.push(*result as u8);
            }
        }
        Ok(encode_payload(
            self.kind(),
            ChannelId::CONTROL,
            &body,
            &output_limits(),
        )?)
    }

    pub fn decode(frame: &[u8]) -> Result<Self, OutputCodecError> {
        let (header, body) = decode_payload(frame, &output_limits())?;
        if !header.channel.is_control() || !header.kind.is_output() {
            return invalid();
        }
        let mut input = Input(body);
        let message = match header.kind {
            FrameKind::OutputBind => {
                let mut grant = [0; OUTPUT_GRANT_BYTES];
                grant.copy_from_slice(input.take(OUTPUT_GRANT_BYTES)?);
                if input.0.len() > OUTPUT_CREDENTIAL_BYTES {
                    return invalid();
                }
                Self::Bind {
                    grant: OutputGrant(grant),
                    credential: input.rest(),
                }
            }
            FrameKind::OutputReady => {
                let (stream, generation, first, next, cursor) = (
                    input.u64()?,
                    input.u64()?,
                    input.u64()?,
                    input.u64()?,
                    input.u64()?,
                );
                let window = u32::from_be_bytes(
                    input
                        .take(4)?
                        .try_into()
                        .map_err(|_| OutputCodecError::InvalidMessage)?,
                );
                if stream == 0
                    || generation == 0
                    || first > cursor
                    || cursor > next
                    || window == 0
                    || window > OUTPUT_WINDOW_BYTES
                    || input.0.len() > OUTPUT_PRELUDE_BYTES
                {
                    return invalid();
                }
                Self::Ready {
                    stream,
                    generation,
                    first,
                    next,
                    cursor,
                    window,
                    prelude: input.rest(),
                }
            }
            FrameKind::OutputData => {
                let (generation, offset) = (input.u64()?, input.u64()?);
                if generation == 0
                    || input.0.is_empty()
                    || input.0.len() > OUTPUT_DATA_BYTES
                    || offset.checked_add(input.0.len() as u64).is_none()
                {
                    return invalid();
                }
                Self::Data {
                    generation,
                    offset,
                    bytes: input.rest(),
                }
            }
            FrameKind::OutputConsumed | FrameKind::OutputEnd => {
                let (generation, next) = (input.u64()?, input.u64()?);
                if generation == 0 {
                    return invalid();
                }
                if header.kind == FrameKind::OutputConsumed {
                    Self::Consumed { generation, next }
                } else {
                    Self::End { generation, next }
                }
            }
            FrameKind::OutputGap => {
                let (generation, from, next) = (input.u64()?, input.u64()?, input.u64()?);
                if generation == 0 || from >= next || input.0.len() > OUTPUT_PRELUDE_BYTES {
                    return invalid();
                }
                Self::Gap {
                    generation,
                    from,
                    next,
                    prelude: input.rest(),
                }
            }
            FrameKind::OutputMetadata => {
                if input.0.is_empty() || input.0.len() > OUTPUT_METADATA_BYTES {
                    return invalid();
                }
                Self::Metadata(input.rest())
            }
            FrameKind::InputData => {
                let sequence = input.u64()?;
                if sequence == 0 || input.0.is_empty() || input.0.len() > INPUT_DATA_BYTES {
                    return invalid();
                }
                Self::InputData {
                    sequence,
                    bytes: input.rest(),
                }
            }
            FrameKind::InputResult => {
                let sequence = input.u64()?;
                let result = match input.take(1)?[0] {
                    0 => InputResult::Written,
                    1 => InputResult::NotAdmitted,
                    2 => InputResult::Failed,
                    _ => return invalid(),
                };
                if sequence == 0 {
                    return invalid();
                }
                Self::InputResult { sequence, result }
            }
            FrameKind::OutputError => Self::Error(
                match u16::from_be_bytes(
                    input
                        .take(2)?
                        .try_into()
                        .map_err(|_| OutputCodecError::InvalidMessage)?,
                ) {
                    1 => OutputErrorCode::Unauthorized,
                    2 => OutputErrorCode::Expired,
                    3 => OutputErrorCode::Revoked,
                    4 => OutputErrorCode::InvalidCursor,
                    5 => OutputErrorCode::InvalidMessage,
                    6 => OutputErrorCode::ResourceLimit,
                    7 => OutputErrorCode::Stopping,
                    _ => return invalid(),
                },
            ),
            _ => return invalid(),
        };
        if !input.0.is_empty() {
            return invalid();
        }
        Ok(message)
    }
}

fn invalid<T>() -> Result<T, OutputCodecError> {
    Err(OutputCodecError::InvalidMessage)
}
fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_be_bytes());
}
fn output_limits() -> Limits {
    Limits {
        max_control_frame: OUTPUT_PAYLOAD_BYTES,
        max_bulk_frame: OUTPUT_PAYLOAD_BYTES,
        ..Limits::default()
    }
}
struct Input<'a>(&'a [u8]);
impl Input<'_> {
    fn take(&mut self, length: usize) -> Result<&[u8], OutputCodecError> {
        if self.0.len() < length {
            return invalid();
        }
        let (head, tail) = self.0.split_at(length);
        self.0 = tail;
        Ok(head)
    }
    fn u64(&mut self) -> Result<u64, OutputCodecError> {
        Ok(u64::from_be_bytes(
            self.take(8)?
                .try_into()
                .map_err(|_| OutputCodecError::InvalidMessage)?,
        ))
    }
    fn rest(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0).to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        frame::{FrameHeader, HEADER_BYTES},
        version::PROTOCOL_VERSION,
    };

    #[test]
    fn every_message_roundtrips_without_json_output_encoding() {
        let messages = [
            OutputMessage::Bind {
                grant: OutputGrant([7; 32]),
                credential: b"private".to_vec(),
            },
            OutputMessage::Ready {
                stream: 1,
                generation: 1,
                first: 10,
                next: 20,
                cursor: 10,
                window: OUTPUT_WINDOW_BYTES,
                prelude: b"\x1b[?1006h".to_vec(),
            },
            OutputMessage::Data {
                generation: 1,
                offset: 10,
                bytes: vec![0, 255, 27, 13, 10],
            },
            OutputMessage::Consumed {
                generation: 1,
                next: 15,
            },
            OutputMessage::Gap {
                generation: 2,
                from: 15,
                next: 90,
                prelude: vec![],
            },
            OutputMessage::Metadata(b"{}".to_vec()),
            OutputMessage::End {
                generation: 2,
                next: 90,
            },
            OutputMessage::Error(OutputErrorCode::Revoked),
            OutputMessage::InputData {
                sequence: 1,
                bytes: vec![0, 255, 27],
            },
            OutputMessage::InputResult {
                sequence: 1,
                result: InputResult::Written,
            },
            OutputMessage::InputResult {
                sequence: 2,
                result: InputResult::NotAdmitted,
            },
            OutputMessage::InputResult {
                sequence: 3,
                result: InputResult::Failed,
            },
        ];
        for message in messages {
            let frame = message.encode().unwrap();
            assert_eq!(OutputMessage::decode(&frame).unwrap(), message);
            for length in 0..HEADER_BYTES {
                assert!(OutputMessage::decode(&frame[..length]).is_err());
            }
            let mut trailing = frame.clone();
            trailing.push(0);
            assert!(OutputMessage::decode(&trailing).is_err());
        }
        let raw = vec![0xff; OUTPUT_DATA_BYTES];
        let frame = OutputMessage::Data {
            generation: 1,
            offset: 0,
            bytes: raw.clone(),
        }
        .encode()
        .unwrap();
        assert_eq!(frame.len(), HEADER_BYTES + 16 + raw.len());
        assert_eq!(&frame[HEADER_BYTES + 16..], raw);
    }

    #[test]
    fn malformed_fields_and_oversized_payloads_are_rejected() {
        for message in [
            OutputMessage::Data {
                generation: 0,
                offset: 0,
                bytes: vec![1],
            },
            OutputMessage::Data {
                generation: 1,
                offset: u64::MAX,
                bytes: vec![1],
            },
            OutputMessage::Data {
                generation: 1,
                offset: 0,
                bytes: vec![],
            },
            OutputMessage::Data {
                generation: 1,
                offset: 0,
                bytes: vec![0; OUTPUT_DATA_BYTES + 1],
            },
            OutputMessage::Bind {
                grant: OutputGrant([0; 32]),
                credential: vec![0; OUTPUT_CREDENTIAL_BYTES + 1],
            },
            OutputMessage::Gap {
                generation: 2,
                from: 12,
                next: 12,
                prelude: vec![],
            },
            OutputMessage::Metadata(vec![0; OUTPUT_METADATA_BYTES + 1]),
            OutputMessage::InputData {
                sequence: 0,
                bytes: vec![1],
            },
            OutputMessage::InputData {
                sequence: 1,
                bytes: vec![],
            },
            OutputMessage::InputData {
                sequence: 1,
                bytes: vec![0; INPUT_DATA_BYTES + 1],
            },
            OutputMessage::InputResult {
                sequence: 0,
                result: InputResult::Written,
            },
        ] {
            assert!(message.encode().is_err());
        }
        let mut frame = OutputMessage::Consumed {
            generation: 1,
            next: 2,
        }
        .encode()
        .unwrap();
        frame.extend_from_slice(&[0]);
        frame[8..12].copy_from_slice(&17_u32.to_be_bytes());
        assert!(OutputMessage::decode(&frame).is_err());
        let mut frame = OutputMessage::Error(OutputErrorCode::Revoked)
            .encode()
            .unwrap();
        frame[HEADER_BYTES..].copy_from_slice(&999_u16.to_be_bytes());
        assert!(OutputMessage::decode(&frame).is_err());
    }

    #[test]
    fn output_messages_require_current_version_and_dedicated_control_channel() {
        let mut frame = OutputMessage::End {
            generation: 1,
            next: 0,
        }
        .encode()
        .unwrap();
        assert_eq!(
            FrameHeader::decode(&frame).unwrap().version,
            PROTOCOL_VERSION
        );
        frame[0..2].copy_from_slice(&3_u16.to_be_bytes());
        assert!(OutputMessage::decode(&frame).is_err());
        frame[0..2].copy_from_slice(&PROTOCOL_VERSION.to_be_bytes());
        frame[4..8].copy_from_slice(&1_u32.to_be_bytes());
        assert!(OutputMessage::decode(&frame).is_err());
    }

    #[test]
    fn debug_redacts_secrets_and_terminal_content() {
        let bind = OutputMessage::Bind {
            grant: OutputGrant([42; 32]),
            credential: b"secret-credential".to_vec(),
        };
        let text = format!("{bind:?}");
        assert!(!text.contains("secret"));
        assert!(!text.contains("42"));
        assert_eq!(
            format!("{:?}", OutputGrant([42; 32])),
            "OutputGrant([REDACTED])"
        );
    }
}
