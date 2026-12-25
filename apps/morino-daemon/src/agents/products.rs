//! Product registrations the daemon chooses to execute.
//!
//! Each product owns its profile, factory and catalog; the parent composes the
//! registry and never lets a client decide which products exist here.
pub(super) mod agy;
pub(super) mod claude;
pub(super) mod codex;
mod follow_up;
pub(super) mod pi;
