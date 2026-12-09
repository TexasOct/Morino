//! What an external plugin hands the host for one tab.
//!
//! A built-in tab keeps its payload in a Rust type. An external plugin cannot,
//! so it sends this envelope: the kind it belongs to, the key that identifies it
//! and a bounded JSON body the host stores and returns without interpreting.
//!
//! The limits are part of the contract, not a tuning knob. A payload is written
//! into the layout file and carried across a process boundary, so a peer that
//! sends more is refused at the boundary instead of growing the file.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::KindId;

/// Largest serialized `body`.
pub const MAX_PAYLOAD_BODY_BYTES: usize = 16 * 1024;

/// Largest resource key. The key is part of tab identity and of the layout file.
pub const MAX_PAYLOAD_KEY_BYTES: usize = 512;

/// Largest whole envelope, key and framing included.
pub const MAX_PAYLOAD_BYTES: usize = MAX_PAYLOAD_BODY_BYTES + MAX_PAYLOAD_KEY_BYTES + 1024;

/// One external tab's identity and body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalPayload {
    pub kind: KindId,
    pub key: String,
    #[serde(default)]
    pub body: Value,
}

/// Why an envelope was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayloadError {
    /// The key is empty; an empty key cannot identify a tab.
    KeyEmpty,
    KeyTooLong {
        bytes: usize,
    },
    BodyTooLarge {
        bytes: usize,
    },
    /// The bytes are longer than any valid envelope before parsing.
    FrameTooLarge {
        bytes: usize,
    },
    /// The envelope itself did not decode.
    Malformed,
}

impl ExternalPayload {
    /// Build an envelope, validating it as if it came from another process.
    pub fn new(kind: KindId, key: impl Into<String>, body: Value) -> Result<Self, PayloadError> {
        let payload = Self {
            kind,
            key: key.into(),
            body,
        };
        payload.validate()?;
        Ok(payload)
    }

    /// Check the key and body limits.
    pub fn validate(&self) -> Result<(), PayloadError> {
        if self.key.is_empty() {
            return Err(PayloadError::KeyEmpty);
        }
        if self.key.len() > MAX_PAYLOAD_KEY_BYTES {
            return Err(PayloadError::KeyTooLong {
                bytes: self.key.len(),
            });
        }
        let bytes = self.body_bytes();
        if bytes > MAX_PAYLOAD_BODY_BYTES {
            return Err(PayloadError::BodyTooLarge { bytes });
        }
        Ok(())
    }

    /// Serialized size of the body. Encoded on demand: the body is small by
    /// contract, and keeping the bytes would only cost memory.
    fn body_bytes(&self) -> usize {
        serde_json::to_vec(&self.body).map_or(usize::MAX, |bytes| bytes.len())
    }

    /// Decode an envelope from another process, refusing oversized frames before
    /// parsing them.
    pub fn decode(bytes: &[u8]) -> Result<Self, PayloadError> {
        if bytes.len() > MAX_PAYLOAD_BYTES {
            return Err(PayloadError::FrameTooLarge { bytes: bytes.len() });
        }
        let payload: Self = serde_json::from_slice(bytes).map_err(|_| PayloadError::Malformed)?;
        payload.validate()?;
        Ok(payload)
    }

    /// Encode for the layout file or for a transport.
    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn payload(body: Value) -> Result<ExternalPayload, PayloadError> {
        ExternalPayload::new(KindId::from_static("demo"), "demo-1", body)
    }

    #[test]
    fn an_envelope_round_trips_with_its_kind_and_body() {
        let payload = payload(json!({ "url": "https://example.test" })).unwrap();
        assert_eq!(
            ExternalPayload::decode(&payload.encode()),
            Ok(payload.clone())
        );
        assert_eq!(payload.kind, KindId::from_static("demo"));
    }

    #[test]
    fn an_empty_or_oversized_key_is_refused() {
        assert_eq!(
            ExternalPayload::new(KindId::from_static("demo"), "", Value::Null),
            Err(PayloadError::KeyEmpty)
        );
        let key = "k".repeat(MAX_PAYLOAD_KEY_BYTES + 1);
        assert_eq!(
            ExternalPayload::new(KindId::from_static("demo"), key, Value::Null),
            Err(PayloadError::KeyTooLong {
                bytes: MAX_PAYLOAD_KEY_BYTES + 1
            })
        );
    }

    #[test]
    fn an_oversized_body_is_refused_before_it_reaches_storage() {
        let body = json!({ "text": "x".repeat(MAX_PAYLOAD_BODY_BYTES) });
        assert!(matches!(
            payload(body),
            Err(PayloadError::BodyTooLarge { .. })
        ));
    }

    #[test]
    fn a_frame_longer_than_any_valid_envelope_is_refused_before_parsing() {
        let bytes = vec![b' '; MAX_PAYLOAD_BYTES + 1];
        assert_eq!(
            ExternalPayload::decode(&bytes),
            Err(PayloadError::FrameTooLarge {
                bytes: MAX_PAYLOAD_BYTES + 1
            })
        );
        assert_eq!(ExternalPayload::decode(b"{"), Err(PayloadError::Malformed));
    }

    #[test]
    fn a_body_is_optional_and_an_unknown_member_is_ignored() {
        let decoded: ExternalPayload =
            serde_json::from_str(r#"{"kind":"demo","key":"k","future":1}"#).unwrap();
        assert_eq!(decoded.body, Value::Null);
        assert_eq!(decoded.kind, KindId::from_static("demo"));
    }
}
