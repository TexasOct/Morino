//! Frozen, zero-business-logic `supervisor.v2` process container.
//!
//! Hosts PTY and piped-stdio child processes across primary worker restarts
//! without importing any domain, wire, or application crates.

pub mod protocol;

#[cfg(feature = "client")]
pub mod client;
#[cfg(feature = "host")]
pub mod process;
#[cfg(feature = "host")]
pub mod server;

#[cfg(all(test, feature = "host"))]
mod tests;
