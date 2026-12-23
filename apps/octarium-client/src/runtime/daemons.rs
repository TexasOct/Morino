//! Multi-daemon connection pool, host-scoped registry projection and keepalive health.
//!
//! Each daemon keeps its own `BackendOwner`, `ServiceId`, `ReconnectState`,
//! `LinkHealthSnapshot`, and host-scoped projects/workspaces. Projects on
//! different daemons never merge even when paths or titles match.

mod commands;
mod pool;
mod registry_cache;
mod secondary;

pub(super) use commands::Command;
pub(crate) use commands::ProfileChange;
pub(super) use pool::DaemonPool;

#[cfg(test)]
pub(super) use crate::daemon::DEAD_LINK_MISSES;
pub(super) use crate::daemon::is_dead_link;

#[cfg(test)]
mod tests;
