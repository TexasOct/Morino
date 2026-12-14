//! Daemon communication mechanisms independent of the application and UI.

pub mod async_runtime;
pub mod bootstrap;
pub mod control_lane;
mod framed_connection;
mod handshake;
pub mod inbound;
pub mod lease;
pub mod observe;
pub mod outbound;
pub mod output;
pub mod request;
pub mod subscription;
mod unix;

pub use framed_connection::{Connection, ConnectionError};
pub use handshake::{LaneHandshakeError, hello, negotiate_lane};
pub use unix::UnixHalf;
