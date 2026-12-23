//! Bind subscription RPCs to the original client and its authenticated lane.
use std::{sync::Arc, task::Waker};

use octarium_ui_core::ipc::{inbound::SubscriptionFrame, subscription::LocalSubscription};
use octarium_wire::lifecycle::WireUnsubscribed;

use super::{RemoteClient, RemoteError};

/// A live server subscription whose events are demultiplexed by the reader.
pub struct RemoteSubscription {
    pub(super) client: Arc<RemoteClient>,
    pub(super) local: LocalSubscription,
}

impl RemoteSubscription {
    pub fn id(&self) -> u64 {
        self.local.id()
    }

    #[cfg(all(any(test, feature = "service-tests"), unix))]
    pub fn received_revision(&self) -> u64 {
        self.local.queue().received_revision()
    }

    pub fn try_next(&self) -> Option<SubscriptionFrame> {
        self.local.queue().pop()
    }

    #[cfg(all(any(test, feature = "service-tests"), unix))]
    pub fn wake_current_thread(&self) {
        self.local.queue().wake_current_thread();
    }

    pub(crate) fn register_waker(&self, waker: &Waker) {
        self.local.queue().register_waker(waker);
    }

    /// Ask the daemon to stop the subscription and wait for its acknowledgement.
    pub fn unsubscribe(&mut self) -> Result<WireUnsubscribed, RemoteError> {
        self.local.stop();
        let (operation, arguments) = self.local.unsubscribe_request();
        self.client.call(operation, arguments)
    }

    pub(crate) async fn unsubscribe_async(&mut self) -> Result<WireUnsubscribed, RemoteError> {
        self.local.stop();
        let (operation, arguments) = self.local.unsubscribe_request();
        self.client.call_async(operation, arguments).await
    }

    pub(super) fn stop(&self) {
        if self.local.stop() {
            // The daemon also drops its connection-owned subscription on close.
            let (operation, arguments) = self.local.unsubscribe_request();
            let _ = self.client.send_without_wait(operation, arguments);
        }
    }
}

impl Drop for RemoteSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}
