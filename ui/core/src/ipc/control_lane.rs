//! First failure, reply settlement, and native cancellation for one control lane.
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};

use octarium_sync::PoisonExt;
use octarium_transport::Transport;

use crate::ipc::inbound::{Invalidation, LaneInbox};

pub(crate) type Wake = Arc<dyn Fn() + Send + Sync>;
type RevokeOutput = Box<dyn Fn(&str) -> Vec<Wake> + Send + Sync>;

pub struct ControlLane {
    first_failure: Mutex<Option<Invalidation>>,
    pub inbox: Arc<LaneInbox>,
    next_subscription: AtomicU64,
    cancel: Mutex<Box<dyn Transport>>,
    revoke_output: RevokeOutput,
}

impl ControlLane {
    pub fn new(
        cancel: Box<dyn Transport>,
        revoke_output: impl Fn(&str) -> Vec<Wake> + Send + Sync + 'static,
    ) -> Self {
        Self {
            first_failure: Mutex::default(),
            inbox: Arc::default(),
            next_subscription: AtomicU64::new(0),
            cancel: Mutex::new(cancel),
            revoke_output: Box::new(revoke_output),
        }
    }

    pub fn reserve_subscription_id(&self) -> u64 {
        self.next_subscription.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn first_failure(&self) -> Option<Invalidation> {
        self.first_failure.lock_or_recover().clone()
    }

    pub(crate) fn closed_reason(&self) -> Option<String> {
        self.first_failure().map(|failure| failure.detail)
    }

    /// Fence writes without notifying consumers while the writer is held.
    pub fn record_first_failure(&self, failure: Invalidation) -> Invalidation {
        self.first_failure
            .lock_or_recover()
            .get_or_insert(failure)
            .clone()
    }

    pub fn close(&self, failure: Invalidation) {
        let failure = self.record_first_failure(failure);
        let wakes = self
            .inbox
            .close(&failure.detail, || (self.revoke_output)(&failure.detail));
        for wake in wakes {
            wake();
        }
        self.cancel_io();
    }

    pub fn owner_dropped(&self) {
        for wake in (self.revoke_output)("daemon connection owner dropped") {
            wake();
        }
        self.cancel_io();
    }

    pub fn cancel_io(&self) {
        let _ = self.cancel.lock_or_recover().shutdown();
    }
}
