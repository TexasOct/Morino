//! The business-agnostic surface kernel.
//!
//! Two halves live here. [`plugin`] is the runtime contract every feature
//! implements: identities, descriptors, the host bridge (snapshot in,
//! commands and events out), guards, services and demand accounting.
//! [`frame`] is the engine that owns the tiling tree, the retained native
//! layer, the right drawer, close custody and the persisted layout. Neither
//! half names a feature.

pub mod frame;
pub mod plugin;
