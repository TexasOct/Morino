//! QUIC endpoint, identity pinning and a framed lane for the remote backend.
//!
//! This crate owns transport mechanics only. `octarium-protocol` owns the frame
//! header, handshake and limits; `octarium-wire` owns payloads. The current slice
//! exposes one bidirectional stream as a [`Transport`](octarium_transport::Transport)
//! so the existing handshake and codec can be exercised over QUIC.
//!
//! Boundary rules:
//! - The server is trusted by an SPKI pin, not the public Web PKI.
//! - QUIC 0-RTT and datagrams are disabled; connection migration is disabled in this iteration.
//! - A lane moves exactly one frame per call and never splits or merges frames.
//! - QUIC stream identifiers stay inside this crate.
mod endpoint;
mod error;
mod identity;
mod session;
mod stream;

pub use endpoint::{QuicClient, QuicConnection, QuicServer};
pub use error::QuicError;
pub use identity::{
    ClientAuthority, ClientIdentity, ClientKey, PinnedServerVerifier, ServerIdentity, pin_hex,
    spki_fingerprint,
};
pub use session::{QuicClientSession, QuicServerSession};
pub use stream::QuicStream;
