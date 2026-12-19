//! Framed lanes between an Octarium client and a backend process.
//!
//! The crate has two layers:
//! - [`transport`] and [`session`] define the contract: one complete frame per call and the
//!   `Hello`/`Ready` exchange every lane completes.
//! - [`lanes`] contains the concrete implementations: the Unix-domain lane and the in-memory duplex
//!   used by loopback tests.
//!
//! Framing, version and limits stay in `octarium-protocol`; a TCP or QUIC
//! implementation only adds IO and credential checks. The local endpoint
//! profile and token are owned by `octarium-bootstrap`, not this crate.
//!
//! Boundary rules:
//! - Transports block. Callers run them off the UI thread and publish results through their own
//!   wake mechanism.
//! - Memory sends report backpressure immediately; native stream writes may block. Concurrent
//!   drivers require adapter-supplied bounded writes and independent cancellation via `FrameLane`.
//! - The handshake is bounded by the transport, not by a timer here. A caller that needs a deadline
//!   applies it to the transport.
mod lane;
mod lanes;
pub mod loopback_tls;
mod output;
pub mod remote_tls;
mod session;
mod transport;

/// PTY endpoint name for the shared framed-lane ownership contract.
/// Authentication and PTY flow control belong to the connector and its driver,
/// not to a second I/O representation.
pub use lane::FrameLane as OutputLane;
pub use lane::{DuplexTransport, FrameLane};
pub use lanes::{
    MemoryTransport, TcpAcceptor, TcpTransport, UnixAcceptor, UnixTransport, connect_tcp,
    connect_unix, duplex,
};
pub use output::{OutputConnector, OutputSignal, TcpOutputConnector, UnixOutputConnector};
pub use session::{
    HandshakeError, Session, accept, accept_first_frame, accept_with, connect, connect_with,
    connect_with_reply_timeout, prepare_accept,
};
pub use transport::{
    FRAME_WRITE_TIMEOUT, Transport, TransportError, send_frame, send_frame_interruptible,
};
