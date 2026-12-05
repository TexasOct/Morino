//! Daemon communication mechanisms independent of the application and UI.

pub mod async_runtime;
pub mod bootstrap;
pub mod client_import;
pub mod control_lane;
pub mod file_create;
pub mod files;
mod framed_connection;
pub mod git;
mod handshake;
pub mod inbound;
pub mod local_tls;
pub mod observe;
pub mod outbound;
pub mod permission;
pub mod provisioning;
pub mod pty;
pub mod query_queue;
pub mod recovery;
pub mod registry;
pub mod request;
pub mod session;
pub mod subscription;
mod unix;
pub mod workspace;

pub use framed_connection::{Connection, ConnectionError};
pub use handshake::{LaneHandshakeError, hello, negotiate_lane};
pub use unix::UnixHalf;
