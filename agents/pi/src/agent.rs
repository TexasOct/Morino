//! Pi adapter mechanics behind the neutral runtime ports.
//!
//! Product identity, advertised capabilities and registration live in
//! `morino-daemon`. This module retains only the stable native-format key
//! and the codec, catalog and runtime mechanisms.
/// Stable native configuration/storage key, not a product version.
pub const KEY: &str = "pi";

pub mod catalog;
pub mod child;
pub mod commands;
pub mod runtime;
pub mod subagents;
mod values;
