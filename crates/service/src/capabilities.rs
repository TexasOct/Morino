//! The local service's capability advertisement: one declaration shared by the
//! desktop host, the daemon and the tests.

use std::num::NonZeroUsize;

use octarium_api::{Capabilities, capabilities::LocalLifetimePolicy};

/// Capacities, feature switches and lifetime policy of one local service.
use crate::REQUEST_CAPACITY;
use crate::SUBSCRIPTION_CAPACITY;
pub fn desktop() -> Capabilities {
    // The queue capacities are non-zero compile-time constants; a `min` fallback
    // keeps this total without an infallible `expect`.
    let nonzero = |value: usize| NonZeroUsize::new(value).unwrap_or(NonZeroUsize::MIN);
    Capabilities {
        sessions: true,
        settings: true,
        extensions: true,
        files: true,
        file_save: true,
        workspace_registry: true,
        request_capacity: nonzero(REQUEST_CAPACITY),
        subscription_capacity: nonzero(SUBSCRIPTION_CAPACITY),
        lifetime: LocalLifetimePolicy::desktop(),
    }
}
