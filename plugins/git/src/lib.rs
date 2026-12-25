//! The Git feature: the read-only reader over the injected lane, the lane seam
//! the client adapts, repository onboarding drafts, and the Git NSH panes.
//!
//! The reader validates every result against the scope, repository authority
//! and revision it was asked for; it never executes a command on its own. All
//! rendering lives in [`view`], which reads the App's published model through
//! [`view::GitModel`] and shares the product's theme and components.
pub(crate) mod graph;
pub mod hybrid;
pub mod ipc;
pub mod local_summary;
pub mod overview;
pub mod pane;
pub(crate) mod patch;
pub mod plugin;
pub mod port;
pub mod reader;
pub mod runtime;
pub mod setup;
pub(crate) mod style;
pub mod surface;
pub mod view;

pub use hybrid::rust_plugin;
