//! Legacy combined v3 metadata document: schema, validation and on-disk store.
//!
//! Split client and backend documents live in [`super::state`]. The limits and
//! scalar predicates in [`validation`] are shared with those documents, while
//! the v3 document itself is only read for migration and recovery.

pub(super) mod schema;
pub(super) mod store;
pub(super) mod validation;
