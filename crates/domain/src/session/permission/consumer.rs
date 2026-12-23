//! A responding client explicitly holds interest. Event subscription and focus
//! are not permission-response authority. A lost interest epoch never revives.
use std::{
    collections::HashMap,
    convert::Infallible,
    fmt::{Debug, Formatter},
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

#[derive(Clone, Default, Debug)]
pub struct PermissionConsumer {
    state: Arc<Mutex<State>>,
    lifecycle: Arc<Mutex<()>>,
}

/// An external interest held by one responding epoch. Release must only enqueue
/// cleanup, must not block, and must not call back into the consumer.
#[derive(Default)]
pub struct PermissionConsumerLease(Option<Box<dyn FnOnce() + Send>>);

impl PermissionConsumerLease {
    pub fn new(release: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(release)))
    }
}

impl Debug for PermissionConsumerLease {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PermissionConsumerLease")
            .finish_non_exhaustive()
    }
}

impl Drop for PermissionConsumerLease {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}
#[derive(Default, Debug)]
struct State {
    count: usize,
    epoch: u64,
    next_waiter: u64,
    waiters: HashMap<u64, Waker>,
    lease: Option<PermissionConsumerLease>,
}
/// Keep on the shared responding controller, not each visible tab or subscription.
pub struct PermissionConsumerGuard {
    consumer: PermissionConsumer,
    epoch: u64,
}
impl PermissionConsumer {
    pub fn acquire(&self) -> PermissionConsumerGuard {
        self.try_acquire_with(|| Ok::<_, Infallible>(PermissionConsumerLease::default()))
            .unwrap_or_else(|never| match never {})
    }

    /// Register an external interest only for the first responder of an epoch.
    /// Registration and final withdrawal are serialized, but registration never
    /// holds the state lock used by decision enqueue and revocation observers.
    /// A failed registration does not publish an epoch. Do not reenter this
    /// consumer from `register` or from the returned lease's release callback.
    pub fn try_acquire_with<E>(
        &self,
        register: impl FnOnce() -> Result<PermissionConsumerLease, E>,
    ) -> Result<PermissionConsumerGuard, E> {
        let _lifecycle = self.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        let first = self.state.lock().unwrap_or_else(|e| e.into_inner()).count == 0;
        let lease = if first { Some(register()?) } else { None };
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.count = state
            .count
            .checked_add(1)
            .expect("permission consumer count exhausted");
        if state.count == 1 {
            state.epoch = state
                .epoch
                .checked_add(1)
                .expect("permission consumer epoch exhausted");
        }
        if first {
            state.lease = lease;
        }
        Ok(PermissionConsumerGuard {
            consumer: self.clone(),
            epoch: state.epoch,
        })
    }

    /// Withdraw a responding owner even if stale guards remain alive. Those
    /// guards cannot decrement or revive a later epoch.
    pub fn revoke(&self) {
        let lifecycle = self.lifecycle.lock().unwrap_or_else(|e| e.into_inner());
        let (lease, waiters) = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.count = 0;
            (state.lease.take(), std::mem::take(&mut state.waiters))
        };
        drop(lease);
        drop(lifecycle);
        for waker in waiters.into_values() {
            waker.wake();
        }
    }

    /// The epoch is nonzero only while an explicit responding owner exists.
    pub fn current(&self) -> Option<u64> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.count > 0).then_some(state.epoch)
    }
    /// Linearize a short decision enqueue with withdrawal. The closure must not
    /// block or call back into this consumer.
    pub fn with_current<T>(&self, epoch: u64, action: impl FnOnce() -> T) -> Option<T> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.count > 0 && state.epoch == epoch).then(action)
    }
    pub fn revoked(&self, epoch: u64) -> impl Future<Output = ()> + Send + '_ {
        Revoked {
            consumer: self,
            epoch,
            waiter: None,
        }
    }
}
impl Drop for PermissionConsumerGuard {
    fn drop(&mut self) {
        let lifecycle = self
            .consumer
            .lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let (lease, waiters) = {
            let mut state = self
                .consumer
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if state.count == 0 || state.epoch != self.epoch {
                return;
            }
            state.count -= 1;
            if state.count != 0 {
                return;
            }
            state.epoch = state
                .epoch
                .checked_add(1)
                .expect("permission consumer epoch exhausted");
            (state.lease.take(), std::mem::take(&mut state.waiters))
        };
        drop(lease);
        drop(lifecycle);
        for waker in waiters.into_values() {
            waker.wake();
        }
    }
}
struct Revoked<'a> {
    consumer: &'a PermissionConsumer,
    epoch: u64,
    waiter: Option<u64>,
}
impl Future for Revoked<'_> {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let mut state = this
            .consumer
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.count == 0 || state.epoch != this.epoch {
            return Poll::Ready(());
        }
        let id = *this.waiter.get_or_insert_with(|| {
            state.next_waiter = state
                .next_waiter
                .checked_add(1)
                .expect("permission waiter sequence exhausted");
            state.next_waiter
        });
        state.waiters.insert(id, cx.waker().clone());
        Poll::Pending
    }
}
impl Drop for Revoked<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.waiter {
            self.consumer
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .waiters
                .remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    fn lease(counter: &Arc<AtomicUsize>) -> PermissionConsumerLease {
        let counter = counter.clone();
        PermissionConsumerLease::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        })
    }

    #[test]
    fn external_interest_follows_last_responder_not_registry_lifetime() {
        let consumer = PermissionConsumer::default();
        let releases = Arc::new(AtomicUsize::new(0));
        let first = consumer
            .try_acquire_with(|| Ok::<_, ()>(lease(&releases)))
            .unwrap();
        let epoch = consumer.current().unwrap();
        let second = consumer
            .try_acquire_with(|| -> Result<_, ()> { panic!("already registered") })
            .unwrap();
        drop(first);
        assert_eq!(releases.load(Ordering::SeqCst), 0);
        assert_eq!(consumer.current(), Some(epoch));
        drop(second);
        assert_eq!(releases.load(Ordering::SeqCst), 1);
        assert_eq!(consumer.current(), None);
        let next = consumer
            .try_acquire_with(|| Ok::<_, ()>(lease(&releases)))
            .unwrap();
        assert_ne!(consumer.current(), Some(epoch));
        assert!(
            consumer
                .with_current(epoch, || panic!("stale decision"))
                .is_none()
        );
        drop(next);
        assert_eq!(releases.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn failed_registration_publishes_no_interest_and_can_retry() {
        let consumer = PermissionConsumer::default();
        assert!(
            consumer
                .try_acquire_with(|| Err::<PermissionConsumerLease, _>("offline"))
                .is_err()
        );
        assert_eq!(consumer.current(), None);
        let guard = consumer.acquire();
        assert!(consumer.current().is_some());
        drop(guard);
        assert_eq!(consumer.current(), None);
    }

    #[test]
    fn explicit_withdrawal_makes_retained_guards_inert() {
        let consumer = PermissionConsumer::default();
        let releases = Arc::new(AtomicUsize::new(0));
        let stale = consumer
            .try_acquire_with(|| Ok::<_, ()>(lease(&releases)))
            .unwrap();
        let old = consumer.current().unwrap();
        consumer.revoke();
        assert_eq!(releases.load(Ordering::SeqCst), 1);
        let next = consumer
            .try_acquire_with(|| Ok::<_, ()>(lease(&releases)))
            .unwrap();
        let epoch = consumer.current().unwrap();
        drop(stale);
        assert_eq!(consumer.current(), Some(epoch));
        assert_ne!(epoch, old);
        assert_eq!(releases.load(Ordering::SeqCst), 1);
        drop(next);
        assert_eq!(releases.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn registration_is_not_visible_until_complete_and_revoke_cannot_lose_it() {
        let consumer = PermissionConsumer::default();
        let entered = Arc::new(Barrier::new(2));
        let finish = Arc::new(Barrier::new(2));
        let releases = Arc::new(AtomicUsize::new(0));
        let thread = std::thread::spawn({
            let consumer = consumer.clone();
            let entered = entered.clone();
            let finish = finish.clone();
            let releases = releases.clone();
            move || {
                consumer
                    .try_acquire_with(|| {
                        entered.wait();
                        finish.wait();
                        Ok::<_, ()>(lease(&releases))
                    })
                    .unwrap()
            }
        });
        entered.wait();
        assert_eq!(consumer.current(), None);
        let revoke = std::thread::spawn({
            let consumer = consumer.clone();
            move || consumer.revoke()
        });
        finish.wait();
        let guard = thread.join().unwrap();
        revoke.join().unwrap();
        assert_eq!(consumer.current(), None);
        assert_eq!(releases.load(Ordering::SeqCst), 1);
        drop(guard);
        assert_eq!(releases.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn interest_is_shared_and_an_old_epoch_does_not_revive() {
        let consumer = PermissionConsumer::default();
        assert_eq!(consumer.current(), None);
        let a = consumer.acquire();
        let epoch = consumer.current().unwrap();
        let b = consumer.acquire();
        drop(a);
        assert_eq!(consumer.current(), Some(epoch));
        drop(b);
        assert_eq!(consumer.current(), None);
        let _new = consumer.acquire();
        assert_ne!(consumer.current(), Some(epoch));
        let mut future = std::pin::pin!(consumer.revoked(epoch));
        assert!(matches!(
            future
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop())),
            Poll::Ready(())
        ));
    }
}
