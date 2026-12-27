//! Workspace and session synchronization: workspace observation, detail
//! stream coordination, and daemon transport.

pub mod details;
pub mod transport;
pub(crate) mod workspace;

pub use workspace::WorkspaceObservation;
