//! Atomic snapshot/listener registration and bounded per-observer delivery.
use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroUsize,
    sync::{Arc, Mutex, Weak},
};

use octarium_sync::PoisonExt;

use crate::{
    error::{BackendError, ErrorCode},
    identity::{EventCursor, ResourceKey, RuntimeLease, ServiceId, SessionKey, WorkspaceKey},
    requests::{failed, lock_error},
    snapshots::{RegistrySnapshot, SessionSnapshot},
};

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Notifications collected while an adapter commits its state and event queues.
/// Invoke them only after releasing the adapter's own revision barrier.
#[must_use = "notify observers after releasing the adapter state locks"]
pub struct EventWakes(Vec<Wake>);

impl EventWakes {
    pub fn notify(self) {
        for wake in self.0 {
            wake();
        }
    }
}

#[derive(Clone, Debug)]
pub enum BackendEvent {
    TerminalAgentsChanged(crate::terminal_agents::TerminalAgentStates),
    QueueRecoveriesChanged,
    RegistryChanged(RegistrySnapshot),
    SessionChanged(Arc<SessionSnapshot>),
    SessionReleased(RuntimeLease),
    /// Catalog membership removal, including a dormant session without a lease.
    SessionRemoved(SessionKey),
    WorkspaceReleased(WorkspaceKey),
    Diagnostic {
        resource: ResourceKey,
        error: BackendError,
    },
}
#[derive(Clone, Debug)]
pub struct Event<T> {
    pub cursor: EventCursor,
    pub value: T,
    /// Separate from delivery order: a control-only change can retain the same viewport source.
    pub viewport_publication: Option<std::num::NonZeroU64>,
}
#[derive(Clone, Debug)]
pub enum SubscriptionPoll<T> {
    Empty,
    Event(Event<T>),
    ResyncRequired { cursor: EventCursor },
    Closed,
}
type EventFilter<T> = Arc<dyn Fn(&T) -> bool + Send + Sync>;

struct Listener<T> {
    queue: VecDeque<Event<T>>,
    capacity: usize,
    high_water: usize,
    overflows: u64,
    lagged: bool,
    wake: Option<Wake>,
    filter: Option<EventFilter<T>>,
}
impl<T: Clone> Listener<T> {
    fn enqueue(
        &mut self,
        cursor: &EventCursor,
        value: &T,
        viewport_publication: Option<std::num::NonZeroU64>,
    ) -> bool {
        if self.filter.as_ref().is_some_and(|filter| !filter(value)) {
            return false;
        }
        if !self.lagged {
            if self.queue.len() == self.capacity {
                self.queue.clear();
                self.lagged = true;
                self.overflows = self.overflows.saturating_add(1);
            } else {
                self.queue.push_back(Event {
                    cursor: cursor.clone(),
                    value: value.clone(),
                    viewport_publication,
                });
                self.high_water = self.high_water.max(self.queue.len());
            }
        }
        true
    }
}

/// Count-only observation of one listener. Not a payload-byte or heap estimate.
/// High-water and overflow counts cover this listener's lifetime; explicit
/// resync barriers do not count as capacity overflows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubscriptionQueueStats {
    pub depth: usize,
    pub capacity: usize,
    pub high_water: usize,
    pub overflows: u64,
    pub lagged: bool,
}

struct Hub<S, T> {
    snapshot: S,
    cursor: EventCursor,
    next: u64,
    listeners: BTreeMap<u64, Arc<Mutex<Listener<T>>>>,
    closed: bool,
}
impl<T> Subscription<T> {
    /// Apply a resource filter before an event enters this listener's queue.
    ///
    /// Unrelated events do not consume queue capacity, do not advance the
    /// listener's lag state, and do not wake it. The producer still advances
    /// the subscription status cursor; the caller resynchronizes from a fresh
    /// snapshot when it detects a gap.
    pub fn set_filter<F>(&self, filter: F)
    where
        F: Fn(&T) -> bool + Send + Sync + 'static,
    {
        self.listener.lock_or_recover().filter = Some(Arc::new(filter));
    }
}

pub struct EventHub<S, T> {
    inner: Arc<Mutex<Hub<S, T>>>,
}
pub struct Bootstrap<S, T> {
    pub snapshot: S,
    pub cursor: EventCursor,
    pub subscription: Subscription<T>,
}
pub struct Subscription<T> {
    listener: Arc<Mutex<Listener<T>>>,
    status: Arc<dyn Fn() -> Result<(EventCursor, bool), BackendError> + Send + Sync>,
    unregister: Option<Box<dyn FnOnce() + Send + Sync>>,
}
impl<S: Clone + Send + 'static, T: Clone + Send + 'static> EventHub<S, T> {
    pub fn new(service: ServiceId, snapshot: S) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Hub {
                snapshot,
                cursor: EventCursor {
                    service,
                    revision: 0,
                },
                next: 0,
                listeners: BTreeMap::new(),
                closed: false,
            })),
        }
    }
    pub fn snapshot_subscribe(
        &self,
        capacity: NonZeroUsize,
        wake: Option<Wake>,
    ) -> Result<Bootstrap<S, T>, BackendError> {
        self.subscribe_projected(capacity, wake, None, S::clone)
    }

    /// Filter before registration and capture only the requested projection.
    /// Both run inside the publication lock; neither may re-enter the hub.
    pub fn snapshot_subscribe_filtered<P>(
        &self,
        capacity: NonZeroUsize,
        wake: Option<Wake>,
        filter: impl Fn(&T) -> bool + Send + Sync + 'static,
        project: impl FnOnce(&S) -> P,
    ) -> Result<Bootstrap<P, T>, BackendError> {
        self.subscribe_projected(capacity, wake, Some(Arc::new(filter)), project)
    }

    fn subscribe_projected<P>(
        &self,
        capacity: NonZeroUsize,
        wake: Option<Wake>,
        filter: Option<EventFilter<T>>,
        project: impl FnOnce(&S) -> P,
    ) -> Result<Bootstrap<P, T>, BackendError> {
        let mut hub = self.inner.try_lock().map_err(lock_error)?;
        if hub.closed {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "event service is closed",
            ));
        }
        let id = hub.next.checked_add(1).ok_or_else(|| {
            BackendError::new(ErrorCode::Closed, "subscription sequence exhausted")
        })?;
        hub.next = id;
        let listener = Arc::new(Mutex::new(Listener {
            queue: VecDeque::new(),
            capacity: capacity.get(),
            high_water: 0,
            overflows: 0,
            lagged: false,
            wake,
            filter,
        }));
        hub.listeners.insert(id, listener.clone());
        let status_hub = Arc::downgrade(&self.inner);
        let unregister_hub = Arc::downgrade(&self.inner);
        let cursor = hub.cursor.clone();
        let snapshot = project(&hub.snapshot);
        Ok(Bootstrap {
            snapshot,
            cursor: cursor.clone(),
            subscription: Subscription {
                listener,
                status: Arc::new(move || {
                    if let Some(inner) = status_hub.upgrade() {
                        let hub = inner.try_lock().map_err(lock_error)?;
                        Ok((hub.cursor.clone(), hub.closed))
                    } else {
                        Ok((cursor.clone(), true))
                    }
                }),
                unregister: Some(Box::new(move || unregister(unregister_hub, id))),
            },
        })
    }
    /// Read a small projection without cloning state or registering a listener.
    pub fn read_projected<P>(&self, project: impl FnOnce(&S) -> P) -> Result<P, BackendError> {
        let hub = self.inner.try_lock().map_err(lock_error)?;
        if hub.closed {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "event service is closed",
            ));
        }
        Ok(project(&hub.snapshot))
    }

    /// Commit an event with the exact viewport publication it describes.
    pub fn publish_with_viewport(
        &self,
        update: impl FnOnce(&mut S, u64) -> (T, Option<std::num::NonZeroU64>),
    ) -> Result<EventCursor, BackendError> {
        self.publish_projected(|_| true, update)
    }

    /// Worker-only update. State and all observer cursors commit under one lock.
    /// The closure must update authoritative state and return its corresponding event.
    pub fn publish(&self, update: impl FnOnce(&mut S) -> T) -> Result<EventCursor, BackendError> {
        self.publish_if(|_| true, update)
    }
    /// Evaluate the predicate under the publication lock. An unchanged
    /// projection consumes neither a revision nor queue space for listeners.
    pub fn publish_if(
        &self,
        changed: impl FnOnce(&S) -> bool,
        update: impl FnOnce(&mut S) -> T,
    ) -> Result<EventCursor, BackendError> {
        self.publish_projected(changed, |state, _| (update(state), None))
    }

    fn publish_projected(
        &self,
        changed: impl FnOnce(&S) -> bool,
        update: impl FnOnce(&mut S, u64) -> (T, Option<std::num::NonZeroU64>),
    ) -> Result<EventCursor, BackendError> {
        let mut hub = self.inner.lock().map_err(|_| failed())?;
        if hub.closed {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "event service is closed",
            ));
        }
        if !changed(&hub.snapshot) {
            return Ok(hub.cursor.clone());
        }
        let revision = hub
            .cursor
            .revision
            .checked_add(1)
            .ok_or_else(|| BackendError::new(ErrorCode::Closed, "event revision exhausted"))?;
        let (value, viewport_publication) = update(&mut hub.snapshot, revision);
        hub.cursor.revision = revision;
        let cursor = hub.cursor.clone();
        let mut wakes = Vec::new();
        for listener in hub.listeners.values() {
            let mut listener = listener.lock().map_err(|_| failed())?;
            if !listener.enqueue(&cursor, &value, viewport_publication) {
                continue;
            }
            if let Some(wake) = &listener.wake {
                wakes.push(wake.clone());
            }
        }
        drop(hub);
        for wake in wakes {
            wake();
        }
        Ok(cursor)
    }
    /// Worker-only full replacement after the previous event stream lost state.
    ///
    /// The replacement and invalidation of existing listeners commit under one
    /// lock, without fabricating an event. `replace` receives the next committed
    /// cursor so snapshots that embed a cursor can keep it consistent. Like a
    /// publish closure, it must not re-enter this hub.
    ///
    /// Existing subscriptions remain `ResyncRequired` until replaced by a fresh
    /// snapshot/subscription. Wakes run after the hub and listener locks release.
    pub fn replace_snapshot_and_require_resync(
        &self,
        replace: impl FnOnce(&EventCursor) -> S,
    ) -> Result<EventCursor, BackendError> {
        let mut hub = self.inner.lock().map_err(|_| failed())?;
        if hub.closed {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "event service is closed",
            ));
        }
        let revision = hub
            .cursor
            .revision
            .checked_add(1)
            .ok_or_else(|| BackendError::new(ErrorCode::Closed, "event revision exhausted"))?;
        let mut cursor = hub.cursor.clone();
        cursor.revision = revision;
        let snapshot = replace(&cursor);
        hub.snapshot = snapshot;
        hub.cursor = cursor.clone();
        let mut wakes = Vec::new();
        for listener in hub.listeners.values() {
            let mut listener = listener.lock().map_err(|_| failed())?;
            listener.queue.clear();
            listener.lagged = true;
            if let Some(wake) = &listener.wake {
                wakes.push(wake.clone());
            }
        }
        drop(hub);
        for wake in wakes {
            wake();
        }
        Ok(cursor)
    }
    pub fn close(&self) -> Result<(), BackendError> {
        let mut hub = self.inner.lock().map_err(|_| failed())?;
        hub.closed = true;
        let wakes: Vec<_> = hub
            .listeners
            .values()
            .filter_map(|l| l.lock().ok().and_then(|l| l.wake.clone()))
            .collect();
        drop(hub);
        for wake in wakes {
            wake();
        }
        Ok(())
    }
}
fn unregister<S, T>(hub: Weak<Mutex<Hub<S, T>>>, id: u64) {
    if let Some(hub) = hub.upgrade()
        && let Ok(mut hub) = hub.lock()
    {
        hub.listeners.remove(&id);
    }
}
impl<T> Subscription<T> {
    /// Observe counters without blocking or inspecting/cloning queued events.
    /// This takes only the listener lock and never acquires the hub lock.
    pub fn try_queue_stats(&self) -> Result<SubscriptionQueueStats, BackendError> {
        let listener = self.listener.try_lock().map_err(lock_error)?;
        Ok(SubscriptionQueueStats {
            depth: listener.queue.len(),
            capacity: listener.capacity,
            high_water: listener.high_water,
            overflows: listener.overflows,
            lagged: listener.lagged,
        })
    }

    pub fn try_poll(&self) -> Result<SubscriptionPoll<T>, BackendError> {
        // Acquire hub before listener, matching publisher lock order.
        let (cursor, closed) = (self.status)()?;
        let mut listener = self.listener.try_lock().map_err(lock_error)?;
        if listener.lagged {
            return Ok(SubscriptionPoll::ResyncRequired { cursor });
        }
        if let Some(event) = listener.queue.pop_front() {
            return Ok(SubscriptionPoll::Event(event));
        }
        Ok(if closed {
            SubscriptionPoll::Closed
        } else {
            SubscriptionPoll::Empty
        })
    }
}
impl<T> Drop for Subscription<T> {
    fn drop(&mut self) {
        if let Some(unregister) = self.unregister.take() {
            unregister();
        }
    }
}

struct Source<T> {
    cursor: EventCursor,
    next: u64,
    listeners: BTreeMap<u64, Arc<Mutex<Listener<T>>>>,
    closed: bool,
}

/// Producer half of a [`Subscription`] for adapters that do not own backend
/// state, such as a socket client replaying already committed daemon events.
///
/// The source keeps the same delivery contract as [`EventHub`]: cursors advance
/// monotonically, a full listener queue clears and reports `ResyncRequired`,
/// and drops unregister synchronously.
pub struct SubscriptionSource<T> {
    inner: Arc<Mutex<Source<T>>>,
}

impl<T: Clone + Send + 'static> SubscriptionSource<T> {
    pub fn new(cursor: EventCursor) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Source {
                cursor,
                next: 0,
                listeners: BTreeMap::new(),
                closed: false,
            })),
        }
    }

    pub fn subscribe(
        &self,
        capacity: NonZeroUsize,
        wake: Option<Wake>,
    ) -> Result<Subscription<T>, BackendError> {
        let mut source = self.inner.try_lock().map_err(lock_error)?;
        if source.closed {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "event source is closed",
            ));
        }
        let id = source.next.checked_add(1).ok_or_else(|| {
            BackendError::new(ErrorCode::Closed, "subscription sequence exhausted")
        })?;
        source.next = id;
        let listener = Arc::new(Mutex::new(Listener {
            queue: VecDeque::new(),
            capacity: capacity.get(),
            high_water: 0,
            overflows: 0,
            lagged: false,
            wake,
            filter: None,
        }));
        source.listeners.insert(id, listener.clone());
        let status = Arc::downgrade(&self.inner);
        let unregister = Arc::downgrade(&self.inner);
        let fallback = source.cursor.clone();
        Ok(Subscription {
            listener,
            status: Arc::new(move || {
                if let Some(inner) = status.upgrade() {
                    let source = inner.try_lock().map_err(lock_error)?;
                    Ok((source.cursor.clone(), source.closed))
                } else {
                    Ok((fallback.clone(), true))
                }
            }),
            unregister: Some(Box::new(move || {
                if let Some(inner) = unregister.upgrade()
                    && let Ok(mut source) = inner.lock()
                {
                    source.listeners.remove(&id);
                }
            })),
        })
    }

    /// Deliver one committed event to every listener.
    pub fn publish(&self, cursor: EventCursor, value: T) -> Result<(), BackendError> {
        self.publish_deferred(cursor, value)?.notify();
        Ok(())
    }

    /// Enqueue under the adapter's revision barrier, without invoking callbacks
    /// that could re-enter the adapter while its state is locked.
    pub fn publish_deferred(
        &self,
        cursor: EventCursor,
        value: T,
    ) -> Result<EventWakes, BackendError> {
        let mut source = self.inner.lock().map_err(|_| failed())?;
        if source.closed {
            return Err(BackendError::new(
                ErrorCode::Closed,
                "event source is closed",
            ));
        }
        source.cursor = cursor.clone();
        let mut wakes = Vec::new();
        for listener in source.listeners.values() {
            let mut listener = listener.lock().map_err(|_| failed())?;
            if !listener.enqueue(&cursor, &value, None) {
                continue;
            }
            if let Some(wake) = &listener.wake {
                wakes.push(wake.clone());
            }
        }
        Ok(EventWakes(wakes))
    }

    /// Invalidate every listener at `cursor`: the adapter could not replay a
    /// gap, so consumers must take a fresh snapshot.
    pub fn require_resync(&self, cursor: EventCursor) -> Result<(), BackendError> {
        self.require_resync_deferred(cursor)?.notify();
        Ok(())
    }

    /// Commit a resync barrier together with adapter state, notifying observers
    /// only after the caller releases its state locks.
    pub fn require_resync_deferred(&self, cursor: EventCursor) -> Result<EventWakes, BackendError> {
        let mut source = self.inner.lock().map_err(|_| failed())?;
        source.cursor = cursor;
        let mut wakes = Vec::new();
        for listener in source.listeners.values() {
            let mut listener = listener.lock().map_err(|_| failed())?;
            listener.queue.clear();
            listener.lagged = true;
            if let Some(wake) = &listener.wake {
                wakes.push(wake.clone());
            }
        }
        Ok(EventWakes(wakes))
    }

    pub fn close(&self) -> Result<(), BackendError> {
        let mut source = self.inner.lock().map_err(|_| failed())?;
        source.closed = true;
        let wakes: Vec<_> = source
            .listeners
            .values()
            .filter_map(|l| l.lock().ok().and_then(|l| l.wake.clone()))
            .collect();
        drop(source);
        for wake in wakes {
            wake();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        num::NonZeroUsize,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        time::Duration,
    };

    use super::{EventHub, SubscriptionPoll, SubscriptionQueueStats, SubscriptionSource};
    use crate::{
        error::ErrorCode,
        identity::{BackendId, EventCursor, ServiceId},
    };

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct Snapshot {
        installed_at: Option<EventCursor>,
        entries: Vec<&'static str>,
    }

    fn hub() -> EventHub<Snapshot, u8> {
        EventHub::new(
            ServiceId {
                backend: BackendId::parse("snapshot-replacement").unwrap(),
                epoch: 1,
            },
            Snapshot {
                installed_at: None,
                entries: vec!["old session"],
            },
        )
    }

    fn capacity(value: usize) -> NonZeroUsize {
        NonZeroUsize::new(value).unwrap()
    }

    #[test]
    fn replacement_resyncs_queued_empty_and_lagged_readers_without_replaying_events() {
        let hub = Arc::new(hub());
        let queued = hub.snapshot_subscribe(capacity(4), None).unwrap();
        let lagged = hub.snapshot_subscribe(capacity(1), None).unwrap();
        for value in [1, 2] {
            hub.publish(|snapshot| {
                snapshot.entries.push("old event");
                value
            })
            .unwrap();
        }
        assert!(matches!(
            lagged.subscription.try_poll().unwrap(),
            SubscriptionPoll::ResyncRequired { cursor } if cursor.revision == 2
        ));
        let wakes = Arc::new(AtomicUsize::new(0));
        let weak = Arc::downgrade(&hub);
        let calls = wakes.clone();
        let empty = hub
            .snapshot_subscribe(
                capacity(4),
                Some(Arc::new(move || {
                    let bootstrap = weak
                        .upgrade()
                        .unwrap()
                        .snapshot_subscribe(capacity(1), None)
                        .expect("wake can re-enter the unlocked hub");
                    assert_eq!(bootstrap.snapshot.entries[0], "replacement session");
                    assert_eq!(
                        bootstrap.snapshot.installed_at.as_ref().unwrap().service,
                        bootstrap.cursor.service
                    );
                    calls.fetch_add(1, Ordering::SeqCst);
                })),
            )
            .unwrap();
        assert!(matches!(
            empty.subscription.try_poll().unwrap(),
            SubscriptionPoll::Empty
        ));
        let replacement = hub
            .replace_snapshot_and_require_resync(|cursor| Snapshot {
                installed_at: Some(cursor.clone()),
                entries: vec!["replacement session"],
            })
            .unwrap();
        assert_eq!(replacement.revision, 3);
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        for reader in [
            &queued.subscription,
            &lagged.subscription,
            &empty.subscription,
        ] {
            for _ in 0..2 {
                assert!(matches!(
                    reader.try_poll().unwrap(),
                    SubscriptionPoll::ResyncRequired { cursor } if cursor == replacement
                ));
            }
            assert!(reader.listener.lock().unwrap().queue.is_empty());
        }
        let fresh = hub.snapshot_subscribe(capacity(1), None).unwrap();
        assert_eq!(fresh.cursor, replacement);
        assert_eq!(fresh.snapshot.installed_at, Some(replacement));
        assert_eq!(fresh.snapshot.entries, vec!["replacement session"]);
        assert!(matches!(
            fresh.subscription.try_poll().unwrap(),
            SubscriptionPoll::Empty
        ));
        let next = hub
            .publish(|snapshot| {
                snapshot.entries.push("new event");
                9
            })
            .unwrap();
        assert_eq!(next.revision, 4);
        assert!(matches!(
            fresh.subscription.try_poll().unwrap(),
            SubscriptionPoll::Event(event) if event.cursor == next && event.value == 9
        ));
        assert!(matches!(
            queued.subscription.try_poll().unwrap(),
            SubscriptionPoll::ResyncRequired { cursor } if cursor == next
        ));
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn replacement_serializes_with_publication_and_atomic_bootstrap() {
        let hub = Arc::new(hub());
        let reader = hub.snapshot_subscribe(capacity(4), None).unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let replacing = hub.clone();
        let replacement = std::thread::spawn(move || {
            replacing.replace_snapshot_and_require_resync(|cursor| {
                entered_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Snapshot {
                    installed_at: Some(cursor.clone()),
                    entries: vec!["replacement session"],
                }
            })
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(
            hub.snapshot_subscribe(capacity(1), None),
            Err(error) if error.code == ErrorCode::Busy
        ));
        let (publishing_tx, publishing_rx) = mpsc::channel();
        let publishing = hub.clone();
        let publisher = std::thread::spawn(move || {
            publishing_tx.send(()).unwrap();
            publishing.publish(|snapshot| {
                snapshot.entries.push("later event");
                7
            })
        });
        publishing_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        release_tx.send(()).unwrap();
        let replaced = replacement.join().unwrap().unwrap();
        let published = publisher.join().unwrap().unwrap();
        assert_eq!(replaced.revision, 1);
        assert_eq!(published.revision, 2);
        assert!(matches!(
            reader.subscription.try_poll().unwrap(),
            SubscriptionPoll::ResyncRequired { cursor } if cursor == published
        ));
        let fresh = hub.snapshot_subscribe(capacity(1), None).unwrap();
        assert_eq!(fresh.cursor, published);
        assert_eq!(fresh.snapshot.installed_at, Some(replaced));
        assert_eq!(
            fresh.snapshot.entries,
            vec!["replacement session", "later event"]
        );
        assert!(matches!(
            fresh.subscription.try_poll().unwrap(),
            SubscriptionPoll::Empty
        ));
    }

    #[test]
    fn closed_or_exhausted_replacement_preserves_state_queues_and_builder() {
        for closed in [true, false] {
            let hub = hub();
            let reader = hub.snapshot_subscribe(capacity(2), None).unwrap();
            hub.publish(|snapshot| {
                snapshot.entries.push("retained event");
                4
            })
            .unwrap();
            if closed {
                hub.close().unwrap();
            } else {
                hub.inner.lock().unwrap().cursor.revision = u64::MAX;
            }
            let (before, cursor) = {
                let state = hub.inner.lock().unwrap();
                (state.snapshot.clone(), state.cursor.clone())
            };
            let built = Cell::new(false);
            let error = hub
                .replace_snapshot_and_require_resync(|_| {
                    built.set(true);
                    Snapshot {
                        installed_at: None,
                        entries: vec!["must not replace"],
                    }
                })
                .unwrap_err();
            assert_eq!(error.code, ErrorCode::Closed);
            assert_eq!(
                error.detail,
                if closed {
                    "event service is closed"
                } else {
                    "event revision exhausted"
                }
            );
            assert!(!built.get());
            let state = hub.inner.lock().unwrap();
            assert_eq!(state.snapshot, before);
            assert_eq!(state.cursor, cursor);
            drop(state);
            assert!(matches!(
                reader.subscription.try_poll().unwrap(),
                SubscriptionPoll::Event(event) if event.value == 4 && event.cursor.revision == 1
            ));
            assert!(matches!(
                (reader.subscription.try_poll().unwrap(), closed),
                (SubscriptionPoll::Closed, true) | (SubscriptionPoll::Empty, false)
            ));
        }
    }

    #[test]
    fn deferred_source_notifications_allow_reentrant_bootstrap_after_commit() {
        for resync in [false, true] {
            let service = ServiceId {
                backend: BackendId::parse("deferred-source").unwrap(),
                epoch: 1,
            };
            let source = Arc::new(super::SubscriptionSource::new(EventCursor {
                service: service.clone(),
                revision: 0,
            }));
            let adapter_revision = Arc::new(std::sync::Mutex::new(0));
            let calls = Arc::new(AtomicUsize::new(0));
            let wake_source = source.clone();
            let wake_revision = adapter_revision.clone();
            let wake_calls = calls.clone();
            let reader = source
                .subscribe(
                    capacity(4),
                    Some(Arc::new(move || {
                        let revision = wake_revision
                            .try_lock()
                            .expect("wake must run outside the adapter commit lock");
                        assert_eq!(*revision, 1);
                        let fresh = wake_source
                            .subscribe(capacity(1), None)
                            .expect("wake can re-enter the event source");
                        assert!(matches!(fresh.try_poll().unwrap(), SubscriptionPoll::Empty));
                        wake_calls.fetch_add(1, Ordering::SeqCst);
                    })),
                )
                .unwrap();
            let cursor = EventCursor {
                service,
                revision: 1,
            };
            let notifications = {
                let mut revision = adapter_revision.lock().unwrap();
                *revision = 1;
                let notifications = if resync {
                    source.require_resync_deferred(cursor.clone()).unwrap()
                } else {
                    source.publish_deferred(cursor.clone(), 7_u8).unwrap()
                };
                assert_eq!(calls.load(Ordering::SeqCst), 0);
                match reader.try_poll().unwrap() {
                    SubscriptionPoll::ResyncRequired { cursor: actual } if resync => {
                        assert_eq!(actual, cursor);
                    }
                    SubscriptionPoll::Event(event) if !resync => {
                        assert_eq!(event.cursor, cursor);
                        assert_eq!(event.value, 7);
                    }
                    other => panic!("expected committed data before notification, got {other:?}"),
                }
                notifications
            };
            notifications.notify();
            assert_eq!(calls.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn queue_stats_cover_hub_and_source_without_changing_delivery() {
        for from_source in [false, true] {
            let hub = hub();
            let initial = hub.snapshot_subscribe(capacity(2), None).unwrap();
            let source = SubscriptionSource::new(initial.cursor.clone());
            let reader = if from_source {
                source.subscribe(capacity(2), None).unwrap()
            } else {
                initial.subscription
            };
            reader.set_filter(|value| *value != 0);
            let publish = |value| {
                let cursor = hub.publish(|_| value).unwrap();
                if from_source {
                    source.publish(cursor, value).unwrap();
                }
            };
            let expected = |depth, high_water, overflows, lagged| SubscriptionQueueStats {
                depth,
                capacity: 2,
                high_water,
                overflows,
                lagged,
            };
            assert_eq!(reader.try_queue_stats().unwrap(), expected(0, 0, 0, false));
            publish(0);
            assert_eq!(reader.try_queue_stats().unwrap(), expected(0, 0, 0, false));
            publish(1);
            publish(2);
            assert_eq!(reader.try_queue_stats().unwrap(), expected(2, 2, 0, false));
            assert!(
                matches!(reader.try_poll().unwrap(), SubscriptionPoll::Event(event) if event.value == 1)
            );
            assert_eq!(reader.try_queue_stats().unwrap(), expected(1, 2, 0, false));
            publish(3);
            publish(4);
            assert_eq!(reader.try_queue_stats().unwrap(), expected(0, 2, 1, true));
            publish(5);
            assert_eq!(reader.try_queue_stats().unwrap(), expected(0, 2, 1, true));
            assert!(
                matches!(reader.try_poll().unwrap(), SubscriptionPoll::ResyncRequired { cursor } if cursor.revision == 6)
            );
            assert_eq!(reader.try_queue_stats().unwrap(), expected(0, 2, 1, true));
        }
    }

    #[test]
    fn queue_stats_do_not_count_explicit_resync_as_overflow_or_acquire_the_hub() {
        let hub = hub();
        let initial = hub.snapshot_subscribe(capacity(2), None).unwrap();
        let source = SubscriptionSource::<u8>::new(initial.cursor.clone());
        let reader = source.subscribe(capacity(2), None).unwrap();
        hub.publish(|_| 1).unwrap();
        hub.replace_snapshot_and_require_resync(|_| Snapshot {
            installed_at: None,
            entries: vec![],
        })
        .unwrap();
        source.require_resync(initial.cursor).unwrap();
        for reader in [&initial.subscription, &reader] {
            let stats = reader.try_queue_stats().unwrap();
            assert!(stats.lagged);
            assert_eq!(stats.depth, 0);
            assert_eq!(stats.overflows, 0);
            let _busy = reader.listener.lock().unwrap();
            assert_eq!(reader.try_queue_stats().unwrap_err().code, ErrorCode::Busy);
        }
        let _hub_lock = hub.inner.lock().unwrap();
        assert_eq!(
            initial.subscription.try_queue_stats().unwrap().high_water,
            1
        );
    }

    #[test]
    fn a_projected_listener_filters_from_the_atomic_capture() {
        let hub = hub();
        let subscription = hub
            .snapshot_subscribe_filtered(
                capacity(1),
                None,
                |value| *value == 7,
                |snapshot| snapshot.entries.len(),
            )
            .unwrap();
        assert_eq!(subscription.snapshot, 1);
        for _ in 0..100 {
            hub.publish(|snapshot| {
                snapshot.entries.push("unrelated");
                1
            })
            .unwrap();
        }
        assert!(matches!(
            subscription.subscription.try_poll().unwrap(),
            SubscriptionPoll::Empty
        ));
        hub.publish(|snapshot| {
            snapshot.entries.push("wanted");
            7
        })
        .unwrap();
        assert!(matches!(
            subscription.subscription.try_poll().unwrap(),
            SubscriptionPoll::Event(event) if event.value == 7
        ));
    }
}
