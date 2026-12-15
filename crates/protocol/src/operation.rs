//! Lineage of one operation and the shapes it resolves to.
//!
//! A remote client names an operation, the host answers it once, and the answer
//! stays queryable for the epoch it belongs to. These payloads carry that
//! lineage; they do not carry the operation's own arguments, which belong to the
//! schema that owns the operation (see `octarium-client`).

use serde::{Deserialize, Serialize};

use crate::handshake::Epoch;

/// Identifies one client operation for the lifetime of a backend epoch.
///
/// The host assigns the sequence when it admits an operation; a client never
/// reuses a sequence after that, so a retry is a new id and a duplicate id is a
/// replay request rather than new work.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct RequestId {
    /// Stable backend identity the host reported in `Ready`.
    pub backend: String,
    /// Host incarnation that admitted the operation.
    pub epoch: Epoch,
    /// Monotonic per-epoch sequence.
    pub sequence: u64,
}

impl RequestId {
    pub fn new(backend: impl Into<String>, epoch: Epoch, sequence: u64) -> Self {
        Self {
            backend: backend.into(),
            epoch,
            sequence,
        }
    }
}

/// A validated operation name from the schema that owns the operation.
///
/// The envelope keeps names opaque so a peer can route operations it does not
/// serve yet and still refuse them with a structured error instead of failing to
/// parse the frame.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OperationName(String);

impl OperationName {
    /// Longest accepted name; keeps routing tables and logs bounded.
    pub const MAX_LENGTH: usize = 64;

    pub fn new(name: &str) -> Result<Self, NameError> {
        if name.is_empty() {
            return Err(NameError::Empty);
        }
        if name.len() > Self::MAX_LENGTH {
            return Err(NameError::TooLong(name.len()));
        }
        if let Some(character) = name
            .chars()
            .find(|character| !matches!(character, 'a'..='z' | '0'..='9' | '_' | '.'))
        {
            return Err(NameError::InvalidCharacter(character));
        }
        Ok(Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for OperationName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Why an [`OperationName`] was rejected. Names are lowercase `snake_case`
/// segments separated by dots, for example `session.submit`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum NameError {
    Empty,
    TooLong(usize),
    InvalidCharacter(char),
}

impl std::fmt::Display for NameError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => formatter.write_str("an operation name is empty"),
            Self::TooLong(length) => write!(
                formatter,
                "an operation name of {length} bytes exceeds {}",
                OperationName::MAX_LENGTH
            ),
            Self::InvalidCharacter(character) => {
                write!(formatter, "an operation name contains '{character}'")
            }
        }
    }
}

impl std::error::Error for NameError {}

/// Structured failure a host reports instead of a bare string.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    /// Stable machine-readable code; clients branch on this, not on `message`.
    pub code: String,
    /// Human-readable detail for logs and diagnostics.
    pub message: String,
}

impl ErrorBody {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

/// What happened to an admitted operation.
///
/// `Unknown` is a first-class outcome: a host that restarted, or lost the
/// operation while it was running, cannot honestly report success or failure,
/// and a client must not retry side-effecting work on it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    /// The host completed the operation; `body` is the operation's result.
    Completed { body: serde_json::Value },
    /// The host refused or failed the operation.
    Failed { error: ErrorBody },
    /// The operation ended without running to completion.
    Cancelled,
    /// The host cannot tell what happened (restart, interrupted work, lost
    /// record). The client reports this as unknown rather than guessing.
    Unknown { reason: String },
}

impl Outcome {
    pub fn completed(body: serde_json::Value) -> Self {
        Self::Completed { body }
    }

    pub fn failed(error: ErrorBody) -> Self {
        Self::Failed { error }
    }

    pub fn unknown(reason: impl Into<String>) -> Self {
        Self::Unknown {
            reason: reason.into(),
        }
    }

    /// True when replaying the operation could duplicate a side effect.
    pub fn may_have_side_effects(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }
}

/// Reply payload for one operation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OperationResult {
    pub id: RequestId,
    pub outcome: Outcome,
}

impl OperationResult {
    pub fn new(id: RequestId, outcome: Outcome) -> Self {
        Self { id, outcome }
    }
}

/// A request for one named operation, carrying its own lineage.
///
/// The envelope names the operation and carries opaque arguments; the schema
/// that owns the operation interprets `arguments`. A peer that does not know
/// the name answers a structured failure instead of failing to parse the frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OperationRequest {
    pub id: RequestId,
    pub name: OperationName,
    #[serde(default)]
    pub arguments: serde_json::Value,
}
impl OperationRequest {
    pub fn new(id: RequestId, name: OperationName) -> Self {
        Self {
            id,
            name,
            arguments: serde_json::Value::Null,
        }
    }
    pub fn with_arguments(mut self, arguments: serde_json::Value) -> Self {
        self.arguments = arguments;
        self
    }
}
/// Idempotent cancellation of an operation by id.
///
/// A cancel that races a completion is not an error: the host answers the
/// operation normally and ignores the late cancel.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CancelRequest {
    pub id: RequestId,
}

impl CancelRequest {
    pub fn new(id: RequestId) -> Self {
        Self { id }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        codec::{decode, decode_payload, encode, encode_payload},
        frame::{ChannelId, FrameKind},
        limits::Limits,
    };

    fn id() -> RequestId {
        RequestId::new("local", Epoch(7), 42)
    }

    #[test]
    fn a_result_round_trips_through_its_frame() {
        let result = OperationResult::new(
            id(),
            Outcome::completed(serde_json::json!({"session": "s1"})),
        );
        let frame = encode(
            FrameKind::Result,
            ChannelId::new(3),
            &result,
            &Limits::default(),
        )
        .expect("encode");

        let (header, decoded) =
            decode::<OperationResult>(&frame, &Limits::default()).expect("decode");

        assert_eq!(header.kind, FrameKind::Result);
        assert_eq!(header.channel, ChannelId::new(3));
        assert_eq!(decoded, result);
    }

    #[test]
    fn outcomes_use_explicit_status_tags() {
        let failed = Outcome::failed(ErrorBody::new("unsupported", "no such operation"));
        let wire = serde_json::to_value(&failed).expect("serialize");
        assert_eq!(wire["status"], "failed");
        assert_eq!(wire["error"]["code"], "unsupported");

        let unknown = Outcome::unknown("host_restart");
        assert_eq!(
            serde_json::to_value(&unknown).expect("serialize")["status"],
            "unknown"
        );
        assert!(unknown.may_have_side_effects());
        assert!(!Outcome::Cancelled.may_have_side_effects());
        assert!(!Outcome::completed(serde_json::json!(null)).may_have_side_effects());
    }

    #[test]
    fn an_id_keeps_its_epoch_as_a_decimal_string() {
        let wire = serde_json::to_value(id()).expect("serialize");
        assert_eq!(
            wire,
            serde_json::json!({"backend": "local", "epoch": "7", "sequence": 42})
        );
    }

    #[test]
    fn an_id_round_trips_at_the_epoch_ceiling() {
        let edge = RequestId::new("local", Epoch(u128::MAX), u64::MAX);
        let wire = serde_json::to_vec(&edge).expect("serialize");
        assert_eq!(
            serde_json::from_slice::<RequestId>(&wire).expect("deserialize"),
            edge
        );
    }

    #[test]
    fn operation_names_reject_values_that_cannot_route() {
        assert!(matches!(OperationName::new(""), Err(NameError::Empty)));
        assert!(matches!(
            OperationName::new(&"a".repeat(OperationName::MAX_LENGTH + 1)),
            Err(NameError::TooLong(65))
        ));
        assert!(matches!(
            OperationName::new("Session.Submit"),
            Err(NameError::InvalidCharacter('S'))
        ));
        assert!(matches!(
            OperationName::new("session submit"),
            Err(NameError::InvalidCharacter(' '))
        ));
        assert_eq!(
            OperationName::new("session.submit")
                .expect("valid")
                .as_str(),
            "session.submit"
        );
    }

    #[test]
    fn an_unknown_field_from_a_newer_peer_is_tolerated() {
        let mut wire = serde_json::to_value(OperationResult::new(id(), Outcome::Cancelled))
            .expect("serialize");
        wire["trace"] = serde_json::json!("abc");

        let decoded: OperationResult = serde_json::from_value(wire).expect("decode");
        assert_eq!(decoded.outcome, Outcome::Cancelled);
    }

    #[test]
    fn a_cancel_names_only_the_operation() {
        let cancel = CancelRequest::new(id());
        let payload = serde_json::to_vec(&cancel).expect("serialize");
        let frame = encode_payload(
            FrameKind::Cancel,
            ChannelId::CONTROL,
            &payload,
            &Limits::default(),
        )
        .expect("encode");

        let (header, payload) = decode_payload(&frame, &Limits::default()).expect("decode");
        assert_eq!(header.kind, FrameKind::Cancel);
        assert_eq!(
            serde_json::from_slice::<CancelRequest>(payload).expect("deserialize"),
            cancel
        );
    }
}
