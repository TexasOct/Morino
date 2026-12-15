//! Split-generation documents of the activated pair.
//!
//! The backend document owns project/workspace definitions, the client document
//! owns preferences, navigation and neutral dock snapshots. Both are stored in
//! the same published generation and validated against each other.

pub(super) mod backend_state;
