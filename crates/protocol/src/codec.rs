//! Bounded frame encoding and decoding.
//!
//! `encode`/`decode` carry a serde payload; `encode_payload`/`decode_payload`
//! wrap or unwrap already-encoded bytes. Both directions reject a payload above
//! the limit negotiated in the handshake, so no caller has to remember it.
use std::fmt;

use serde::{Serialize, de::DeserializeOwned};

use crate::{
    frame::{ChannelId, FrameHeader, FrameKind, HEADER_BYTES},
    limits::Limits,
};

/// A frame that cannot be produced or interpreted under this build and its
/// negotiated limits.
#[derive(Debug)]
pub enum CodecError {
    /// Fewer bytes than a fixed header.
    ShortHeader { received: usize },
    /// The peer speaks a version outside the accepted window.
    UnsupportedVersion {
        supported_min: u16,
        supported_max: u16,
        received: u16,
    },
    /// The frame kind is not part of this version.
    UnknownKind(u8),
    /// Reserved flags were set; this version defines none.
    ReservedFlags(u8),
    /// A handshake or keepalive frame arrived on a stream lane.
    MisplacedControlFrame { kind: FrameKind },
    /// The payload exceeds the limit for its channel.
    FrameTooLarge { length: u32, limit: u32 },
    /// The payload is longer than a frame can describe.
    PayloadTooLong { length: usize },
    /// Fewer payload bytes than the header declares.
    TruncatedPayload { declared: u32, available: usize },
    /// Bytes follow the declared payload; this version has no trailing data.
    TrailingBytes { declared: u32, available: usize },
    /// A binary Chunk envelope failed bounded structural validation.
    InvalidChunk,
    /// The payload could not be serialized.
    Encode(serde_json::Error),
    /// The payload is not valid JSON for the expected type.
    Decode(serde_json::Error),
}

impl fmt::Display for CodecError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ShortHeader { received } => write!(
                formatter,
                "frame header needs {HEADER_BYTES} bytes, received {received}"
            ),
            Self::UnsupportedVersion {
                supported_min,
                supported_max,
                received,
            } => write!(
                formatter,
                "protocol version {received} is outside {supported_min}..={supported_max}"
            ),
            Self::UnknownKind(code) => write!(formatter, "unknown frame kind {code}"),
            Self::ReservedFlags(flags) => {
                write!(
                    formatter,
                    "reserved frame flags must be zero, got {flags:#04x}"
                )
            }
            Self::MisplacedControlFrame { kind } => write!(
                formatter,
                "control frame {kind:?} must use the control channel"
            ),
            Self::FrameTooLarge { length, limit } => {
                write!(formatter, "frame payload {length} exceeds limit {limit}")
            }
            Self::PayloadTooLong { length } => {
                write!(formatter, "payload of {length} bytes does not fit a frame")
            }
            Self::TruncatedPayload {
                declared,
                available,
            } => write!(
                formatter,
                "frame declares {declared} payload bytes, only {available} follow"
            ),
            Self::TrailingBytes {
                declared,
                available,
            } => write!(
                formatter,
                "frame declares {declared} payload bytes, {available} follow"
            ),
            Self::InvalidChunk => formatter.write_str("invalid binary chunk envelope"),
            Self::Encode(error) => write!(formatter, "cannot encode frame payload: {error}"),
            Self::Decode(error) => write!(formatter, "cannot decode frame payload: {error}"),
        }
    }
}

impl std::error::Error for CodecError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Encode(error) | Self::Decode(error) => Some(error),
            _ => None,
        }
    }
}

/// Serialize `value` and wrap it in one complete frame.
pub fn encode<T: Serialize>(
    kind: FrameKind,
    channel: ChannelId,
    value: &T,
    limits: &Limits,
) -> Result<Vec<u8>, CodecError> {
    // Serialize behind the header instead of retaining a JSON buffer while
    // copying it into a second allocation for the complete frame.
    let mut frame = Vec::with_capacity(HEADER_BYTES + 128);
    frame.resize(HEADER_BYTES, 0);
    serde_json::to_writer(&mut frame, value).map_err(CodecError::Encode)?;
    let payload_length = frame.len() - HEADER_BYTES;
    let length = u32::try_from(payload_length).map_err(|_| CodecError::PayloadTooLong {
        length: payload_length,
    })?;
    let header = FrameHeader::new(kind, channel, length);
    header.check_length(limits)?;
    frame[..HEADER_BYTES].copy_from_slice(&header.encode());
    // Writer queues budget frame lengths. Do not retain geometric growth's
    // spare capacity outside that budget while a slow peer holds the frame.
    Ok(frame.into_boxed_slice().into_vec())
}

/// Serialize a payload without framing it.
pub fn serialize<T: Serialize>(value: &T) -> Result<Vec<u8>, CodecError> {
    serde_json::to_vec(value).map_err(CodecError::Encode)
}

/// Deserialize a payload already split from its frame.
pub fn deserialize<T: DeserializeOwned>(payload: &[u8]) -> Result<T, CodecError> {
    serde_json::from_slice(payload).map_err(CodecError::Decode)
}

/// Wrap an already-serialized payload in one complete frame.
pub fn encode_payload(
    kind: FrameKind,
    channel: ChannelId,
    payload: &[u8],
    limits: &Limits,
) -> Result<Vec<u8>, CodecError> {
    let length = u32::try_from(payload.len()).map_err(|_| CodecError::PayloadTooLong {
        length: payload.len(),
    })?;
    let header = FrameHeader::new(kind, channel, length);
    header.check_length(limits)?;
    let mut frame = Vec::with_capacity(HEADER_BYTES + payload.len());
    frame.extend_from_slice(&header.encode());
    frame.extend_from_slice(payload);
    Ok(frame)
}

/// Parse one complete frame and deserialize its payload.
pub fn decode<T: DeserializeOwned>(
    bytes: &[u8],
    limits: &Limits,
) -> Result<(FrameHeader, T), CodecError> {
    let (header, payload) = decode_payload(bytes, limits)?;
    let value = deserialize(payload)?;
    Ok((header, value))
}

/// Parse one complete frame and return its header with the undecoded payload.
pub fn decode_payload<'a>(
    bytes: &'a [u8],
    limits: &Limits,
) -> Result<(FrameHeader, &'a [u8]), CodecError> {
    let header = FrameHeader::decode(bytes)?;
    header.check_length(limits)?;
    let declared = header.length as usize;
    let available = bytes.len() - HEADER_BYTES;
    if available < declared {
        return Err(CodecError::TruncatedPayload {
            declared: header.length,
            available,
        });
    }
    if available > declared {
        return Err(CodecError::TrailingBytes {
            declared: header.length,
            available,
        });
    }
    Ok((header, &bytes[HEADER_BYTES..]))
}

#[cfg(test)]
mod tests {
    mod direct {
        use std::cell::Cell;

        use serde::{Serialize, Serializer};
        use serde_json::json;

        use crate::{
            chunk::{CHUNK_BYTES, ChunkTarget, split_borrowed},
            codec::{CodecError, encode, encode_payload, serialize},
            frame::{ChannelId, FrameKind, HEADER_BYTES},
            limits::Limits,
        };

        #[test]
        fn direct_encoding_matches_reference_bytes_without_retaining_spare_capacity() {
            let limits = Limits::default();
            for length in [0, 1, 127, 128, 129, 255, 256, 257, CHUNK_BYTES * 4] {
                let value = json!({ "text": "x".repeat(length), "escaped": "\n\"\\中文🦀" });
                let payload = serialize(&value).expect("reference serialization");
                let expected =
                    encode_payload(FrameKind::Event, ChannelId::CONTROL, &payload, &limits)
                        .expect("reference frame");
                let actual = encode(FrameKind::Event, ChannelId::CONTROL, &value, &limits)
                    .expect("direct frame");
                assert_eq!(actual, expected);
                assert_eq!(actual.capacity(), actual.len(), "queue budgets use length");
            }
        }

        #[test]
        fn direct_chunk_encoding_preserves_every_byte_value_and_header() {
            let limits = Limits::default();
            let source: Vec<u8> = (0..CHUNK_BYTES + 1).map(|index| index as u8).collect();
            let target = ChunkTarget::Event(9);
            for chunk in split_borrowed(&target, 3, &source).expect("chunks") {
                let payload = serialize(&chunk).expect("reference chunk JSON");
                let expected =
                    encode_payload(FrameKind::Chunk, ChannelId::CONTROL, &payload, &limits)
                        .expect("reference frame");
                let actual = encode(FrameKind::Chunk, ChannelId::CONTROL, &chunk, &limits)
                    .expect("direct chunk frame");
                assert_eq!(actual, expected);
                assert_eq!(actual.capacity(), actual.len());
            }
        }

        #[test]
        fn direct_encoding_checks_the_payload_limit_without_counting_the_header() {
            let value = "12345678";
            let limits = Limits {
                max_control_frame: 10,
                ..Limits::default()
            };
            let frame = encode(FrameKind::Event, ChannelId::CONTROL, &value, &limits)
                .expect("ten JSON payload bytes fit exactly");
            assert_eq!(frame.len(), HEADER_BYTES + 10);
            let stricter = Limits {
                max_control_frame: 9,
                ..limits
            };
            assert!(matches!(
                encode(FrameKind::Event, ChannelId::CONTROL, &value, &stricter),
                Err(CodecError::FrameTooLarge {
                    length: 10,
                    limit: 9
                })
            ));
        }

        struct Failing<'a>(&'a Cell<usize>);

        impl Serialize for Failing<'_> {
            fn serialize<S: Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
                self.0.set(self.0.get() + 1);
                Err(serde::ser::Error::custom(
                    "deliberate serialization failure",
                ))
            }
        }

        #[test]
        fn serialization_errors_still_precede_limit_errors_and_serialize_only_once() {
            let calls = Cell::new(0);
            let limits = Limits {
                max_control_frame: 0,
                ..Limits::default()
            };
            let error = encode(
                FrameKind::Event,
                ChannelId::CONTROL,
                &Failing(&calls),
                &limits,
            )
            .expect_err("serialization failure");
            let CodecError::Encode(error) = error else {
                panic!("serialization must finish before checking frame length")
            };
            assert!(
                error
                    .to_string()
                    .contains("deliberate serialization failure")
            );
            assert_eq!(calls.get(), 1);
        }
    }

    use serde_json::json;

    use super::*;
    use crate::{
        handshake::{ClientIdentity, Hello},
        version::PROTOCOL_VERSION,
    };

    fn hello() -> Hello {
        Hello {
            version: PROTOCOL_VERSION,
            wire_schema_min: 8,
            wire_schema_max: 8,
            client: ClientIdentity {
                name: "octarium-desktop".to_owned(),
                version: "0.1.0".to_owned(),
            },
            limits: Limits::default(),
            credential: None,
        }
    }

    #[test]
    fn typed_payload_roundtrips() {
        let limits = Limits::default();
        let frame =
            encode(FrameKind::Hello, ChannelId::CONTROL, &hello(), &limits).expect("encode");
        let (header, decoded): (_, Hello) = decode(&frame, &limits).expect("decode");

        assert_eq!(header.kind, FrameKind::Hello);
        assert_eq!(header.channel, ChannelId::CONTROL);
        assert_eq!(decoded, hello());
    }

    #[test]
    fn pre_encoded_payload_is_wrapped_without_reserializing() {
        let limits = Limits::default();
        let frame = encode_payload(
            FrameKind::Event,
            ChannelId::CONTROL,
            br#"{"future":true}"#,
            &limits,
        )
        .expect("encode");
        let (header, value): (_, serde_json::Value) = decode(&frame, &limits).expect("decode");

        assert_eq!(header.kind, FrameKind::Event);
        assert_eq!(value, json!({ "future": true }));
    }

    #[test]
    fn unknown_payload_fields_are_tolerated() {
        let limits = Limits::default();
        let payload = json!({
            "version": PROTOCOL_VERSION,
            "wire_schema_min": 8,
            "wire_schema_max": 8,
            "client": { "name": "n", "version": "v", "channel": "future" },
            "limits": serde_json::to_value(limits).expect("limits"),
            "future_field": [1, 2, 3],
        });
        let frame = encode_payload(
            FrameKind::Hello,
            ChannelId::CONTROL,
            &serde_json::to_vec(&payload).expect("payload"),
            &limits,
        )
        .expect("encode");

        let (_, decoded): (_, Hello) = decode(&frame, &limits).expect("additive field");
        assert_eq!(decoded.client.name, "n");
    }

    #[test]
    fn truncated_and_trailing_bytes_are_refused() {
        let limits = Limits::default();
        let frame =
            encode(FrameKind::Event, ChannelId::CONTROL, &hello(), &limits).expect("encode");

        let mut truncated = frame.clone();
        truncated.pop();
        assert!(matches!(
            decode_payload(&truncated, &limits),
            Err(CodecError::TruncatedPayload { .. })
        ));

        let mut trailing = frame.clone();
        trailing.push(0);
        assert!(matches!(
            decode_payload(&trailing, &limits),
            Err(CodecError::TrailingBytes { .. })
        ));
    }

    #[test]
    fn oversize_payload_is_refused_on_encode_and_decode() {
        let limits = Limits::default();
        let oversize = vec![b' '; limits.max_control_frame as usize + 1];

        assert!(matches!(
            encode_payload(FrameKind::Event, ChannelId::CONTROL, &oversize, &limits),
            Err(CodecError::FrameTooLarge { .. })
        ));
        assert!(encode_payload(FrameKind::Event, ChannelId::new(1), &oversize, &limits).is_ok());

        let frame = encode_payload(FrameKind::Event, ChannelId::new(1), &oversize, &limits)
            .expect("bulk lane fits");
        let mut stricter = limits;
        stricter.max_bulk_frame = limits.max_control_frame;
        assert!(matches!(
            decode_payload(&frame, &stricter),
            Err(CodecError::FrameTooLarge { .. })
        ));
    }

    #[test]
    fn invalid_json_is_a_decode_error() {
        let limits = Limits::default();
        let frame =
            encode_payload(FrameKind::Result, ChannelId::CONTROL, b"{", &limits).expect("frame");

        assert!(matches!(
            decode::<serde_json::Value>(&frame, &limits),
            Err(CodecError::Decode(_))
        ));
    }

    #[test]
    fn handshake_frame_on_a_stream_lane_is_refused() {
        let limits = Limits::default();
        let frame = encode(FrameKind::Ready, ChannelId::new(2), &hello(), &limits).expect("encode");

        assert!(matches!(
            decode_payload(&frame, &limits),
            Err(CodecError::MisplacedControlFrame {
                kind: FrameKind::Ready
            })
        ));
    }
}
