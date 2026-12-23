//! Concrete `Transport` implementations shipped by this crate.
//!
//! The contract lives in [`crate::transport`] and [`crate::session`]. These
//! modules add IO and credential handling only; they do not change framing,
//! versioning or limits.
mod memory;
mod stream;
mod tcp;
mod unix;

pub use memory::{MemoryTransport, duplex};
pub use tcp::{TcpAcceptor, TcpTransport, connect_tcp};
pub use unix::{UnixAcceptor, UnixTransport, connect_unix};
