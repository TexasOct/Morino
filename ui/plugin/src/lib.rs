//! Plugin composition for Octarium's built-in UI features.
//!
//! A [`compose::Plugin`] descriptor names one feature's manifest and its
//! worker and window factories. The client keeps one list of them; the window
//! and runtime kernels own the contracts the factories build against.

pub mod compose;
