//! Bounded readiness turns for the parser worker. This owns no child process.
//!
//! The daemon PTY is a request/response handle, not a descriptor the client can
//! poll, so readiness is a coalescing wakeup plus a short deadline. A producer
//! only signals; it never waits for the parser and never performs IO.
use std::{
    sync::{Arc, Condvar, Mutex},
    time::Instant,
};

use octarium_sync::PoisonExt;

#[derive(Clone)]
pub(super) struct Wake {
    ready: Arc<(Mutex<bool>, Condvar)>,
}

pub(super) struct Wait {
    ready: Arc<(Mutex<bool>, Condvar)>,
}

pub(super) fn channel() -> (Wake, Wait) {
    let ready = Arc::new((Mutex::new(false), Condvar::new()));
    (
        Wake {
            ready: ready.clone(),
        },
        Wait { ready },
    )
}

impl Wake {
    /// A pending wakeup already covers this signal, so many inputs coalesce.
    pub(super) fn notify(&self) -> Result<(), String> {
        let (ready, condvar) = &*self.ready;
        *ready.lock_or_recover() = true;
        condvar.notify_one();
        Ok(())
    }
}

impl Wait {
    /// Sleep until woken or the deadline; the caller rechecks every bounded turn.
    pub(super) fn wait(&self, deadline: Instant) {
        self.wait_until(Some(deadline));
    }

    pub(super) fn wait_until(&self, deadline: Option<Instant>) {
        let (ready, condvar) = &*self.ready;
        let mut ready = ready.lock_or_recover();
        while !*ready {
            ready = if let Some(deadline) = deadline {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return;
                }
                condvar
                    .wait_timeout(ready, remaining)
                    .expect("terminal wake condvar")
                    .0
            } else {
                condvar.wait(ready).expect("terminal wake condvar")
            };
        }
        *ready = false;
    }
}
