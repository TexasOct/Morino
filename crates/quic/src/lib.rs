//! QUIC endpoint, identity pinning and a framed lane for the remote backend.
//!
//! This crate owns transport mechanics only. `morino-protocol` owns the frame
//! header, handshake and limits; `morino-wire` owns payloads. The current slice
//! exposes one bidirectional stream as a [`Transport`](morino_transport::Transport)
//! so the existing handshake and codec can be exercised over QUIC.
//!
//! Boundary rules:
//! - The server is trusted by an SPKI pin, not the public Web PKI.
//! - QUIC 0-RTT and datagrams are disabled; connection migration is disabled in this iteration.
//! - A lane moves exactly one frame per call and never splits or merges frames.
//! - QUIC stream identifiers stay inside this crate.
pub mod demux;
mod endpoint;
mod error;
mod identity;
pub mod paired;
mod session;
mod stream;

pub use demux::{DemuxStunPacket, DemuxUdpSocket, StunSocketHandle, StunSocketSender};
pub use endpoint::{QuicClient, QuicConnection, QuicServer};
pub use error::QuicError;
pub use identity::{
    ClientAuthority, ClientIdentity, ClientKey, PinnedServerVerifier, ServerIdentity, pin_hex,
    spki_fingerprint,
};
pub use paired::{
    AcceptedQuicConnection, IncomingQuicPeer, PAIRED_QUIC_ALPN, PairedQuicClient,
    PairedQuicListener, QuicBidiStream,
};
pub use session::{QuicClientSession, QuicServerSession};
pub use stream::QuicStream;
