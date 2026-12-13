//! Multi-daemon connection pool, host-scoped registry projection and keepalive health.
//!
//! Each daemon keeps its own `BackendOwner`, `ServiceId`, `ReconnectState`,
//! `LinkHealthSnapshot`, and host-scoped projects/workspaces. Projects on
//! different daemons never merge even when paths or titles match.

mod commands;
mod pool;
mod registry_cache;
mod secondary;

pub(crate) use commands::ProfileChange;
pub(super) use pool::DaemonPool;

#[cfg(test)]
use std::task::Waker;

#[cfg(test)]
pub(super) use crate::daemon::DEAD_LINK_MISSES;
pub(super) use crate::daemon::is_dead_link;
#[cfg(test)]
use crate::{
    LinkHealth, LinkHealthSnapshot,
    daemon::ProfileError,
    runtime::{snapshot::MemberFeedState, *},
};
#[cfg(test)]
use commands::Command;

#[cfg(test)]
mod tests;
