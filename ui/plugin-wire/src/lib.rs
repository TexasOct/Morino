//! Versioned contract shared by built-in and external client plugins.
//!
//! Everything a plugin contributes or observes is owned data here: no
//! `Signal`, `AnyElement`, handle or callback crosses this boundary, so a
//! plugin compiled separately can speak it. The window keeps its Rust traits;
//! this crate is what an external implementation is translated into.

pub mod document;
pub mod facts;
pub mod frame;
pub mod ids;
pub mod manifest;
pub mod payload;

pub use document::{Action, BodyRequest, Document, DocumentError, Node, Primitive, Tone};
pub use facts::HostFacts;
pub use frame::{FrameFacts, FramePhase};
pub use ids::KindId;
pub use manifest::{BodyKind, Capabilities, PluginManifest};
pub use payload::{ExternalPayload, PayloadError};

/// The contract revision a plugin manifest must fall inside.
///
/// A peer refuses a schema outside `MIN_PLUGIN_SCHEMA_VERSION..=PLUGIN_SCHEMA_VERSION`
/// instead of guessing, the same rule the daemon wire follows.
pub const PLUGIN_SCHEMA_VERSION: u32 = 1;
pub const MIN_PLUGIN_SCHEMA_VERSION: u32 = 1;
