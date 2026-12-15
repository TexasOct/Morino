//! Generation-local authorization for automatic, known-unsent queue dispatch.
use std::sync::{Arc, Mutex};

#[cfg(test)]
mod tests;

/// Backend retains a clone so revocation does not need the runtime mutex.
/// The short dispatch commitment and revocation share one linearization point;
/// revocation cannot recall a prompt already committed before it returned.
#[derive(Clone, Default)]
pub struct QueueDispatchGate(Arc<Mutex<Authority>>);

#[derive(Default)]
struct Authority {
    revision: Option<u64>,
    ready: bool,
    wake: Option<crate::AgentWake>,
}

impl QueueDispatchGate {
    /// Wake only schedules work; it must not synchronously acquire a runtime.
    pub fn set_wake(&self, wake: Option<crate::AgentWake>) {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .wake = wake;
    }

    /// New generations start denied. The revision is the attached settings
    /// observation actually synchronized by Backend, not a requested value.
    pub fn set_authority(&self, revision: Option<u64>, ready: bool) {
        let wake = {
            let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
            let changed = state.revision != revision || state.ready != ready;
            state.revision = revision;
            state.ready = ready;
            (changed && ready).then(|| state.wake.clone()).flatten()
        };
        if let Some(wake) = wake {
            wake();
        }
    }

    /// Execute only a bounded, nonblocking dispatch commitment. Never wait for
    /// transport, poll a runtime, or call Backend while holding this guard.
    pub fn with_ready<T>(&self, revision: u64, commit: impl FnOnce() -> T) -> Option<T> {
        self.with_selection(Some(revision), commit)
    }

    /// Some hosts have synchronized selection but no revisioned settings.
    /// Absence must match exactly and never bypass the readiness check.
    pub fn with_selection<T>(
        &self,
        revision: Option<u64>,
        commit: impl FnOnce() -> T,
    ) -> Option<T> {
        let state = self.0.lock().ok()?;
        if !state.ready || state.revision != revision {
            return None;
        }
        Some(commit())
    }
}
