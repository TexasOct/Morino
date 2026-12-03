//! Bounded subscription delivery.
use std::{collections::VecDeque, sync::Mutex};

use octarium_sync::PoisonExt;
use octarium_wire::lifecycle::{WireResync, WireSubscriptionEvent};

pub const MAX_SUBSCRIPTION_EVENTS: usize = 256;

/// One frame delivered to a subscription consumer.
#[derive(Clone, Debug)]
pub enum SubscriptionFrame {
    Event(WireSubscriptionEvent),
    Resync(WireResync),
    Closed(String),
}

struct SubscriptionQueueState {
    frames: VecDeque<SubscriptionFrame>,
    last_event_revision: u64,
    resync_barrier: Option<u64>,
    closed: bool,
}

pub struct SubscriptionQueue {
    id: u64,
    state: Mutex<SubscriptionQueueState>,
    wake: Mutex<Option<std::thread::Thread>>,
    waker: Mutex<Option<std::task::Waker>>,
}

impl SubscriptionQueue {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            wake: Mutex::new(None),
            waker: Mutex::new(None),
            state: Mutex::new(SubscriptionQueueState {
                frames: VecDeque::new(),
                last_event_revision: 0,
                resync_barrier: None,
                closed: false,
            }),
        }
    }

    pub fn push(&self, frame: SubscriptionFrame) {
        self.push_frame(frame);
        if let Some(worker) = self.wake.lock_or_recover().as_ref() {
            worker.unpark();
        }
        if let Some(waker) = self.waker.lock_or_recover().take() {
            waker.wake();
        }
    }

    pub fn register_waker(&self, waker: &std::task::Waker) {
        let mut slot = self.waker.lock_or_recover();
        if !slot
            .as_ref()
            .is_some_and(|existing| existing.will_wake(waker))
        {
            *slot = Some(waker.clone());
        }
    }

    fn push_frame(&self, frame: SubscriptionFrame) {
        let mut state = self.state.lock_or_recover();
        if state.closed {
            return;
        }
        match frame {
            SubscriptionFrame::Event(event) => {
                state.last_event_revision = state.last_event_revision.max(event.revision);
                if state
                    .resync_barrier
                    .is_some_and(|revision| event.revision <= revision)
                {
                    return;
                }
                if state.frames.len() >= MAX_SUBSCRIPTION_EVENTS {
                    state.frames.clear();
                    let revision = state.last_event_revision;
                    state.resync_barrier = Some(revision);
                    state
                        .frames
                        .push_back(SubscriptionFrame::Resync(WireResync {
                            subscription: self.id,
                            revision,
                            reason: "the client buffer overflowed; resnapshot this subscription"
                                .to_owned(),
                        }));
                    // The event that overflowed the queue is represented by
                    // the resnapshot at or after this revision. Delivering it
                    // after the barrier would contradict the barrier.
                    return;
                }
                state.frames.push_back(SubscriptionFrame::Event(event));
            }
            SubscriptionFrame::Resync(resync) => {
                state.last_event_revision = state.last_event_revision.max(resync.revision);
                // Coalesce barriers rather than allowing repeated Resync frames
                // to grow the supposedly bounded queue. The newest snapshot
                // covers all earlier revisions, including queued events.
                let revision = state.last_event_revision;
                state.resync_barrier = Some(revision);
                state.frames.clear();
                state
                    .frames
                    .push_back(SubscriptionFrame::Resync(WireResync { revision, ..resync }));
            }
            SubscriptionFrame::Closed(reason) => {
                state.closed = true;
                state.frames.clear();
                state.resync_barrier = None;
                state.frames.push_back(SubscriptionFrame::Closed(reason));
            }
        }
    }

    pub fn received_revision(&self) -> u64 {
        self.state.lock_or_recover().last_event_revision
    }

    pub fn wake_current_thread(&self) {
        *self.wake.lock_or_recover() = Some(std::thread::current());
    }

    pub fn pop(&self) -> Option<SubscriptionFrame> {
        let mut state = self.state.lock_or_recover();
        let frame = state.frames.pop_front();
        if matches!(frame, Some(SubscriptionFrame::Resync(_))) {
            state.resync_barrier = None;
        }
        frame
    }
}
