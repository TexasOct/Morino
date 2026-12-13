//! Plugin-to-plugin events: a topic and a JSON payload, no shared signals.
//!
//! Subscriptions are RAII. Delivery reads a snapshot of the subscriber list,
//! so a handler may subscribe, unsubscribe or publish without borrowing the
//! bus twice.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

/// One fact on the bus.
#[derive(Clone, Debug, PartialEq)]
pub struct DomainEvent {
    pub topic: &'static str,
    pub payload: serde_json::Value,
}

impl DomainEvent {
    pub fn new(topic: &'static str, payload: serde_json::Value) -> Self {
        Self { topic, payload }
    }

    pub fn empty(topic: &'static str) -> Self {
        Self {
            topic,
            payload: serde_json::Value::Null,
        }
    }
}

struct Subscriber {
    id: u64,
    active: Rc<Cell<bool>>,
    handler: Rc<dyn Fn(&serde_json::Value)>,
}

type Handlers = Vec<(Rc<Cell<bool>>, Rc<dyn Fn(&serde_json::Value)>)>;

#[derive(Default)]
struct BusInner {
    next: u64,
    subscribers: HashMap<&'static str, Vec<Subscriber>>,
}

/// A broadcast bus shared by every instance in one frame.
#[derive(Clone, Default)]
pub struct EventBus {
    inner: Rc<RefCell<BusInner>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn publish(&self, event: DomainEvent) {
        let handlers: Handlers = {
            let inner = self.inner.borrow();
            inner
                .subscribers
                .get(event.topic)
                .map(|subs| {
                    subs.iter()
                        .map(|sub| (sub.active.clone(), sub.handler.clone()))
                        .collect()
                })
                .unwrap_or_default()
        };
        for (active, handler) in handlers {
            if active.get() {
                handler(&event.payload);
            }
        }
    }

    pub fn subscribe(
        &self,
        topic: &'static str,
        handler: impl Fn(&serde_json::Value) + 'static,
    ) -> EventSubscription {
        let active = Rc::new(Cell::new(true));
        let id = {
            let mut inner = self.inner.borrow_mut();
            inner.next += 1;
            let id = inner.next;
            inner
                .subscribers
                .entry(topic)
                .or_default()
                .push(Subscriber {
                    id,
                    active: active.clone(),
                    handler: Rc::new(handler),
                });
            id
        };
        EventSubscription {
            id,
            topic,
            active,
            bus: Rc::downgrade(&self.inner),
        }
    }

    /// Live subscribers on one topic, for tests and diagnostics.
    pub fn subscriber_count(&self, topic: &str) -> usize {
        self.inner
            .borrow()
            .subscribers
            .get(topic)
            .map(|subs| subs.iter().filter(|sub| sub.active.get()).count())
            .unwrap_or(0)
    }
}

/// One live subscription; delivery stops when it is dropped.
pub struct EventSubscription {
    id: u64,
    topic: &'static str,
    active: Rc<Cell<bool>>,
    bus: Weak<RefCell<BusInner>>,
}

impl EventSubscription {
    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    pub fn unsubscribe(&self) {
        self.active.set(false);
    }
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        self.active.set(false);
        if let Some(bus) = self.bus.upgrade()
            && let Ok(mut bus) = bus.try_borrow_mut()
            && let Some(subs) = bus.subscribers.get_mut(self.topic)
        {
            subs.retain(|sub| sub.id != self.id);
            if subs.is_empty() {
                bus.subscribers.remove(self.topic);
            }
        }
    }
}

impl std::fmt::Debug for EventSubscription {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EventSubscription")
            .field("topic", &self.topic)
            .field("active", &self.active.get())
            .finish()
    }
}
