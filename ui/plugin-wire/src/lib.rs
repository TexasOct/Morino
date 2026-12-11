//! Versioned contract shared by the client's compiled-in plugins.
//!
//! Everything a plugin contributes or observes is owned data here: no
//! `Signal`, `AnyElement`, handle or callback crosses this boundary. The
//! window keeps its Rust traits; this crate holds the identity, facts and
//! declarative body schema they share.

pub mod document;
pub mod facts;
pub mod frame;
pub mod ids;
pub mod manifest;

pub use document::{Action, BodyRequest, Document, DocumentError, Node, Primitive, Tone};
pub use facts::HostFacts;
pub use frame::{FrameFacts, FramePhase};
pub use ids::KindId;
pub use manifest::{BodyKind, Capabilities, PluginManifest};

/// The contract revision a plugin manifest must fall inside.
///
/// A peer refuses a schema outside `MIN_PLUGIN_SCHEMA_VERSION..=PLUGIN_SCHEMA_VERSION`
/// instead of guessing, the same rule the daemon wire follows.
pub const PLUGIN_SCHEMA_VERSION: u32 = 1;
pub const MIN_PLUGIN_SCHEMA_VERSION: u32 = 1;
