//! Kind-agnostic facade over the installed Dock tab behavior table.
//!
//! This module names no built-in feature. The table and its per-kind adapters
//! live in `window::tabs`; callers keep using `kinds::*` so the registry stays
//! one place while the behavior owners remain explicit.

pub(crate) use super::tabs::*;
