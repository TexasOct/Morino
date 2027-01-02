//! Business control lane facade and origin tracking.
use std::sync::atomic::AtomicU64;

mod command;
pub(crate) mod intent_ledger;
pub(crate) mod ledger;
mod query;
pub(crate) mod serve;
pub(crate) mod tasks;
mod upload;
pub(crate) mod writer;

#[cfg(test)]
mod tests;

/// Distinguishes connections that both number their requests from one.
static NEXT_ORIGIN: AtomicU64 = AtomicU64::new(1);
