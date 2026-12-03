//! Original-lane unsubscribe custody.
use super::*;

/// A live server subscription whose events are demultiplexed by the reader.
pub struct RemoteSubscription {
    pub(super) client: Arc<RemoteClient>,
    pub(super) id: u64,
    pub(super) queue: Arc<SubscriptionQueue>,
    pub(super) stopped: AtomicBool,
}

impl RemoteSubscription {
    pub fn id(&self) -> u64 {
        self.id
    }

    #[cfg(all(test, unix))]
    pub(in crate::ipc) fn received_revision(&self) -> u64 {
        self.queue.received_revision()
    }

    pub(crate) fn try_next(&self) -> Option<SubscriptionFrame> {
        self.queue.pop()
    }

    pub(crate) async fn next_async(&self) -> SubscriptionFrame {
        std::future::poll_fn(|cx| {
            self.queue.register_waker(cx.waker());
            match self.queue.pop() {
                Some(frame) => std::task::Poll::Ready(frame),
                None => std::task::Poll::Pending,
            }
        })
        .await
    }

    pub(crate) fn wake_current_thread(&self) {
        self.queue.wake_current_thread();
    }

    pub(crate) fn register_waker(&self, waker: &std::task::Waker) {
        self.queue.register_waker(waker);
    }

    /// Ask the daemon to stop the subscription and wait for its acknowledgement.
    pub fn unsubscribe(&mut self) -> Result<WireUnsubscribed, RemoteError> {
        self.stopped.store(true, Ordering::Release);
        self.client.control_lane.inbox.unsubscribe(self.id);
        self.client.unsubscribe(self.id)
    }

    pub(crate) async fn unsubscribe_async(&mut self) -> Result<WireUnsubscribed, RemoteError> {
        self.stopped.store(true, Ordering::Release);
        self.client.control_lane.inbox.unsubscribe(self.id);
        self.client.unsubscribe_async(self.id).await
    }

    pub(super) fn stop(&self) {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return;
        }
        self.client.control_lane.inbox.unsubscribe(self.id);
        // Best effort: the server also drops the subscription when the
        // connection closes, so a lost acknowledgement cannot leak it forever.
        let _ = self.client.send_without_wait(
            OPERATION_UNSUBSCRIBE,
            serde_json::json!({ "schema": WIRE_SCHEMA_VERSION, "subscription": self.id }),
        );
    }
}

impl Drop for RemoteSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}
