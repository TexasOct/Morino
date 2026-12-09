//! Loading a plugin that lives outside this process.
//!
//! The host side of the contract: a peer answers the questions the window asks,
//! and this crate decides whether its answers may be used. Nothing here trusts a
//! peer. A manifest must speak a schema the host reads, a body must be a document
//! within the limits, and a peer that keeps failing stops being asked.
//!
//! A peer is whatever carries the other end: a dynamic library, a child process
//! or, in tests, a value in this process. That choice is not part of the contract,
//! which is why [`Peer`] describes questions rather than a wire format.

pub mod peer;
pub mod registry;
pub mod view;

pub use peer::{Peer, PeerError};
pub use registry::{ExternalPlugin, Registry, Rejected};
pub use view::{body, unavailable};
