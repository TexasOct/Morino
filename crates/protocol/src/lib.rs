//! Wire format shared by a Morino client and a remote backend service.
//!
//! This crate owns bytes, not services: frame layout, version and ALPN identity,
//! negotiated limits and the handshake envelopes. It depends on no other
//! workspace crate, so the typed `morino-api` vocabulary stays out of the wire
//! contract and is mapped by the client and server adapters instead.
//!
//! Boundary rules:
//! - Business objects are JSON. Chunk envelopes and dedicated PTY messages are bounded binary
//!   payloads behind the versioned fixed-width frame header.
//! - Nothing here carries host paths, `Instant` deadlines or `Arc` sharing. Those are mapped into
//!   wire values before encoding.
//! - Limits travel in the handshake and are negotiated field-wise to the smaller value. A peer
//!   never assumes a limit it did not receive.
//!
//! The reviewed decisions behind these values live in
//! `docs/architecture/README.md` and `docs/architecture/runtime.md`.
//! Historical protocol plans remain in Git history.
mod backend;
mod chunk;
mod codec;
mod frame;
mod handshake;
mod history_data;
mod limits;
mod operation;
mod pty_output;
mod version;
mod wire_schema;

pub use backend::{BackendInfo, Capabilities, LifetimePolicy, OPERATION_BACKEND_INFO};
pub use chunk::{
    CHUNK_BACKEND_BYTES, CHUNK_BYTES, CHUNK_REASSEMBLY_TIMEOUT, ChunkAssembler, ChunkError,
    ChunkFrame, ChunkFrameRef, ChunkTarget, MAX_CHUNKED_BYTES, Reassembled, decode_chunk,
    encode_chunk, split, split_borrowed, validate_frame,
};
pub use codec::{
    CodecError, decode, decode_payload, deserialize, encode, encode_payload, serialize,
};
pub use frame::{ChannelId, FrameHeader, FrameKind, HEADER_BYTES};
pub use handshake::{ClientIdentity, Epoch, Hello, Ready, Refusal, RefusalReason, ServerIdentity};
pub use history_data::{HistoryData, MAX_HISTORY_PAGE_BYTES};
pub use limits::{Limits, LimitsError, negotiate};
pub use operation::{
    CancelRequest, ErrorBody, NameError, OperationName, OperationRequest, OperationResult, Outcome,
    RequestId,
};
pub use pty_output::{
    INPUT_DATA_BYTES, InputResult, OUTPUT_CREDENTIAL_BYTES, OUTPUT_DATA_BYTES, OUTPUT_GRANT_BYTES,
    OUTPUT_METADATA_BYTES, OUTPUT_PAYLOAD_BYTES, OUTPUT_PRELUDE_BYTES, OUTPUT_WINDOW_BYTES,
    OutputCodecError, OutputErrorCode, OutputGrant, OutputMessage,
};
pub use version::{ALPN, MIN_PROTOCOL_VERSION, PROTOCOL_VERSION, compatible};
pub use wire_schema::{WireSchemaRange, WireSchemaRefusal, negotiate_wire_schema};
