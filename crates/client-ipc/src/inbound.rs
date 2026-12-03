//! Replies and subscription frames received on one physical control lane.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, mpsc},
    task::Waker,
    thread::Thread,
    time::Duration,
};

use octarium_protocol::{OperationResult, Outcome, RequestId};
use octarium_sync::PoisonExt;

mod reader;
mod subscription;

pub use reader::{Invalidation, InvalidationReason, ReadObserver, ReaderStartError, spawn_reader};
pub use subscription::{MAX_SUBSCRIPTION_EVENTS, SubscriptionFrame, SubscriptionQueue};

const MAX_PENDING: usize = 256;

pub enum Reply {
    Result(OperationResult),
    History(Vec<u8>),
}

#[derive(Default)]
struct CallWake {
    thread: Option<Thread>,
    waker: Mutex<Option<Waker>>,
}

struct PendingCall {
    sender: mpsc::Sender<Reply>,
    registration: Arc<CallWake>,
    // Only solicited history can assemble bytes; dropping the waiter drops the page.
    history: Option<Vec<u8>>,
}

impl PendingCall {
    fn deliver(self, reply: Reply) {
        let _ = self.sender.send(reply);
        if let Some(driver) = self.registration.thread.as_ref() {
            driver.unpark();
        }
        if let Some(waker) = self.registration.waker.lock_or_recover().take() {
            waker.wake();
        }
    }
}

type PendingCalls = HashMap<RequestId, PendingCall>;

#[derive(Default)]
pub struct LaneInbox {
    pending_calls: Mutex<PendingCalls>,
    subscriptions: Mutex<HashMap<u64, Arc<SubscriptionQueue>>>,
}

#[derive(Debug)]
pub enum RegistrationError {
    Full { limit: usize },
    Duplicate,
}

impl LaneInbox {
    pub fn register(
        self: &Arc<Self>,
        id: RequestId,
        notify: Option<Thread>,
        history: bool,
    ) -> Result<PendingReply, RegistrationError> {
        let (sender, receiver) = mpsc::channel();
        let registration = Arc::new(CallWake {
            thread: notify,
            waker: Mutex::new(None),
        });
        let mut pending = self.pending_calls.lock_or_recover();
        if pending.len() >= MAX_PENDING {
            return Err(RegistrationError::Full { limit: MAX_PENDING });
        }
        if pending.contains_key(&id) {
            return Err(RegistrationError::Duplicate);
        }
        pending.insert(
            id.clone(),
            PendingCall {
                sender,
                registration: registration.clone(),
                history: history.then(Vec::new),
            },
        );
        Ok(PendingReply {
            inbox: self.clone(),
            id,
            registration,
            receiver,
        })
    }

    pub fn subscribe(&self, id: u64) -> Arc<SubscriptionQueue> {
        self.subscribe_with_waker(id, None)
    }

    pub fn subscribe_with_waker(&self, id: u64, waker: Option<&Waker>) -> Arc<SubscriptionQueue> {
        let queue = Arc::new(SubscriptionQueue::new(id));
        if let Some(waker) = waker {
            queue.register_waker(waker);
        }
        self.subscriptions
            .lock_or_recover()
            .insert(id, queue.clone());
        queue
    }

    pub fn deliver_result(&self, result: OperationResult) {
        reader::deliver_result(result, &self.pending_calls);
    }

    pub fn unsubscribe(&self, id: u64) {
        self.subscriptions.lock_or_recover().remove(&id);
    }

    /// Serialize teardown. `before_settlement` fences side streams and can
    /// return notifications for the caller to run after settlement unlocks.
    pub fn close<T>(&self, detail: &str, before_settlement: impl FnOnce() -> T) -> T {
        let mut pending = self.pending_calls.lock_or_recover();
        let deferred = before_settlement();
        for (id, call) in pending.drain() {
            call.deliver(Reply::Result(OperationResult::new(
                id,
                Outcome::unknown(detail.to_owned()),
            )));
        }
        let queues: Vec<_> = self
            .subscriptions
            .lock_or_recover()
            .drain()
            .map(|(_, queue)| queue)
            .collect();
        for queue in queues {
            queue.push(SubscriptionFrame::Closed(detail.to_owned()));
        }
        drop(pending);
        deferred
    }
}

/// Local interest in the reply to one request. Drop never sends or replays it.
pub struct PendingReply {
    inbox: Arc<LaneInbox>,
    id: RequestId,
    registration: Arc<CallWake>,
    receiver: mpsc::Receiver<Reply>,
}

impl PendingReply {
    pub fn wait(&self, remaining: Duration) -> Result<Reply, mpsc::RecvTimeoutError> {
        self.receiver.recv_timeout(remaining)
    }

    pub fn try_recv(&self) -> Result<Reply, mpsc::TryRecvError> {
        self.receiver.try_recv()
    }

    pub fn register_waker(&self, waker: &Waker) {
        let mut slot = self.registration.waker.lock_or_recover();
        if !slot
            .as_ref()
            .is_some_and(|existing| existing.will_wake(waker))
        {
            *slot = Some(waker.clone());
        }
    }
}

impl Drop for PendingReply {
    fn drop(&mut self) {
        let mut calls = self.inbox.pending_calls.lock_or_recover();
        if calls
            .get(&self.id)
            .is_some_and(|call| Arc::ptr_eq(&call.registration, &self.registration))
        {
            calls.remove(&self.id);
        }
    }
}
