//! Split-store lifecycle: activation, migration, runtime coordination and
//! finalization.

pub(crate) mod coordinator;
pub(crate) mod migration;

pub use octarium_client_store::{finalization, paths as activation};
