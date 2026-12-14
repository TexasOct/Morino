//! A typed event bus: a feature asks, the window answers.
//!
//! A feature view should not hold the window in order to ask it for something.
//! The bus has two lanes: a request has exactly one handler that answers, while
//! a subscription broadcasts a fact to every subscriber. Registration is by
//! type, so the two sides agree on a small struct instead of a trait with an
//! implementation in the window.

use std::{
    any::{Any, TypeId},
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

type Registered = Box<dyn Any>;

/// A caller-owned identity for one window, leaf or tab's subscriptions.
///
/// The bus only compares it; which window or leaf it names is the client's
/// business.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ScopeId(pub u64);

/// One live subscription.
///
/// Delivery stops when it is dropped. It holds only the shared flag, so it may
/// outlive the bus value itself without keeping anything alive.
pub struct Subscription {
    active: Rc<Cell<bool>>,
}

impl Subscription {
    /// Whether this subscription still delivers.
    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    /// Stop delivery now, as dropping would.
    pub fn unsubscribe(&self) {
        self.active.set(false);
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.active.set(false);
    }
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Subscription")
            .field("active", &self.active.get())
            .finish()
    }
}

type Subscribed = (Rc<Cell<bool>>, Option<ScopeId>, Registered);

type PendingDelivery = Box<dyn FnOnce(&EventBus)>;
type Subscriber<E> = Rc<dyn Fn(&E)>;

/// Handlers the window registered, keyed by the event they answer.
///
/// One request handler per event type: a second registration replaces the
/// first, so a rebuilt window cannot leave two answers for one question. A
/// subscription appends instead, because several features may observe the same
/// fact. Handlers are single-threaded, like the window that owns them.
#[derive(Default)]
pub struct EventBus {
    handlers: RefCell<HashMap<TypeId, Registered>>,
    subscribers: RefCell<HashMap<TypeId, Vec<Subscribed>>>,
    /// Facts queued by [`Self::publish`], delivered by [`Self::drain`].
    pending: RefCell<Vec<PendingDelivery>>,
    draining: Cell<bool>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register the one handler that answers `E`. Replaces any previous one.
    pub fn request<E: 'static, R: 'static>(&self, handler: Rc<dyn Fn(&E) -> R>) {
        self.handlers
            .borrow_mut()
            .insert(TypeId::of::<E>(), Box::new(handler));
    }

    /// Whether anything answers `E`.
    pub fn answers<E: 'static>(&self) -> bool {
        self.handlers.borrow().contains_key(&TypeId::of::<E>())
    }

    /// Ask one question and take its answer.
    ///
    /// The handler is cloned out of the table before it runs, so a handler may
    /// register another handler or ask while it answers.
    pub fn ask<E: 'static, R: 'static>(&self, event: &E) -> Option<R> {
        let handler = {
            let handlers = self.handlers.borrow();
            handlers
                .get(&TypeId::of::<E>())?
                .downcast_ref::<Rc<dyn Fn(&E) -> R>>()?
                .clone()
        };
        Some(handler(event))
    }

    /// Subscribe to `E`. Every live subscriber runs, in registration order.
    ///
    /// Delivery stops when the returned [`Subscription`] is dropped.
    pub fn subscribe<E: 'static>(&self, handler: Rc<dyn Fn(&E)>) -> Subscription {
        self.subscribe_scoped(None, handler)
    }

    /// Subscribe as part of one window or leaf, released together.
    pub fn subscribe_in<E: 'static>(
        &self,
        scope: ScopeId,
        handler: Rc<dyn Fn(&E)>,
    ) -> Subscription {
        self.subscribe_scoped(Some(scope), handler)
    }

    fn subscribe_scoped<E: 'static>(
        &self,
        scope: Option<ScopeId>,
        handler: Rc<dyn Fn(&E)>,
    ) -> Subscription {
        let active = Rc::new(Cell::new(true));
        self.subscribers
            .borrow_mut()
            .entry(TypeId::of::<E>())
            .or_default()
            .push((active.clone(), scope, Box::new(handler)));
        Subscription { active }
    }

    /// Stop every subscription that belongs to `scope`.
    ///
    /// The owner of a window or leaf calls this once when it goes, instead of
    /// dropping each subscription at its own site.
    pub fn release(&self, scope: ScopeId) {
        for list in self.subscribers.borrow().values() {
            for (active, known, _) in list {
                if *known == Some(scope) {
                    active.set(false);
                }
            }
        }
    }

    /// Queue one fact for the next [`Self::drain`].
    ///
    /// Nothing runs on the publishing stack: a fact published while draining is
    /// delivered in the following round.
    pub fn publish<E: 'static>(&self, event: E) {
        self.pending
            .borrow_mut()
            .push(Box::new(move |bus: &EventBus| {
                bus.deliver(&event);
            }));
    }

    /// Deliver every queued fact, including facts queued while delivering.
    ///
    /// A drain started from inside a delivery is a no-op: the outer loop owns
    /// the queue.
    pub fn drain(&self) {
        if self.draining.replace(true) {
            return;
        }
        loop {
            let round = std::mem::take(&mut *self.pending.borrow_mut());
            if round.is_empty() {
                break;
            }
            for deliver in round {
                deliver(self);
            }
        }
        self.draining.set(false);
    }

    /// Whether a fact is waiting for [`Self::drain`].
    pub fn has_pending(&self) -> bool {
        !self.pending.borrow().is_empty()
    }

    fn deliver<E: 'static>(&self, event: &E) {
        let handlers: Vec<Subscriber<E>> = {
            let mut subscribers = self.subscribers.borrow_mut();
            subscribers
                .get_mut(&TypeId::of::<E>())
                .map(|list| {
                    list.retain(|(active, _, _)| active.get());
                    list.iter()
                        .filter_map(|(_, _, handler)| {
                            handler.downcast_ref::<Subscriber<E>>().cloned()
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        for handler in handlers {
            handler(event);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    struct Ask(u32);
    struct Command(&'static str);
    struct Fact(u32);

    #[test]
    fn a_registered_handler_answers_its_event_and_nothing_else() {
        let bus = EventBus::new();
        assert!(!bus.answers::<Ask>());
        assert_eq!(bus.ask::<Ask, u32>(&Ask(2)), None);
        bus.request::<Ask, u32>(Rc::new(|ask: &Ask| ask.0 * 2));
        assert!(bus.answers::<Ask>());
        assert_eq!(bus.ask::<Ask, u32>(&Ask(2)), Some(4));
        assert!(!bus.answers::<Command>());
    }

    #[test]
    fn a_second_request_replaces_the_first() {
        let bus = EventBus::new();
        bus.request::<Ask, u32>(Rc::new(|_: &Ask| 1));
        bus.request::<Ask, u32>(Rc::new(|_: &Ask| 2));
        assert_eq!(bus.ask::<Ask, u32>(&Ask(0)), Some(2));
    }

    #[test]
    fn a_command_runs_without_an_answer() {
        let bus = EventBus::new();
        let seen = Rc::new(Cell::new(0));
        let recorded = seen.clone();
        bus.request::<Command, ()>(Rc::new(move |command: &Command| {
            recorded.set(command.0.len() as u32);
        }));
        let _ = bus.ask::<Command, ()>(&Command("open"));
        assert_eq!(seen.get(), 4);
        // An unregistered command is a no-op, not a panic.
        let _ = bus.ask::<Ask, ()>(&Ask(1));
    }

    #[test]
    fn a_handler_may_emit_while_it_answers() {
        let bus = Rc::new(EventBus::new());
        let seen = Rc::new(Cell::new(0));
        let inner = bus.clone();
        let recorded = seen.clone();
        bus.request::<Command, ()>(Rc::new(move |command: &Command| {
            recorded.set(command.0.len() as u32);
        }));
        bus.request::<Ask, u32>(Rc::new(move |ask: &Ask| {
            let _ = inner.ask::<Command, ()>(&Command("nested"));
            ask.0 + 1
        }));
        assert_eq!(bus.ask::<Ask, u32>(&Ask(1)), Some(2));
        assert_eq!(seen.get(), 6, "the nested command ran");
    }

    #[test]
    fn every_subscriber_sees_a_published_fact_in_order() {
        let bus = EventBus::new();
        let seen = Rc::new(RefCell::new(Vec::new()));
        let mut subscriptions = Vec::new();
        for name in ["first", "second"] {
            let seen = seen.clone();
            subscriptions.push(bus.subscribe::<Fact>(Rc::new(move |fact: &Fact| {
                seen.borrow_mut().push((name, fact.0));
            })));
        }
        bus.publish(Fact(7));
        assert!(bus.has_pending());
        bus.drain();
        assert!(!bus.has_pending());
        assert_eq!(*seen.borrow(), [("first", 7), ("second", 7)]);
        drop(subscriptions);
    }

    #[test]
    fn dropping_a_subscription_stops_delivery() {
        let bus = EventBus::new();
        let seen = Rc::new(Cell::new(0));
        let recorded = seen.clone();
        let subscription = bus.subscribe::<Fact>(Rc::new(move |_: &Fact| {
            recorded.set(recorded.get() + 1);
        }));
        bus.publish(Fact(1));
        bus.drain();
        assert!(subscription.is_active());
        drop(subscription);
        bus.publish(Fact(2));
        bus.drain();
        assert_eq!(seen.get(), 1, "a dropped subscription sees nothing more");
    }

    #[test]
    fn a_publish_while_draining_is_delivered_in_the_next_round() {
        let bus = Rc::new(EventBus::new());
        let seen = Rc::new(RefCell::new(Vec::new()));
        let inner = bus.clone();
        let recorded = seen.clone();
        let _subscription = bus.subscribe::<Fact>(Rc::new(move |fact: &Fact| {
            recorded.borrow_mut().push(fact.0);
            if fact.0 == 1 {
                inner.publish(Fact(2));
                // Runs before the re-entrant fact: it was only queued.
                recorded.borrow_mut().push(99);
            }
        }));
        bus.publish(Fact(1));
        bus.drain();
        assert_eq!(*seen.borrow(), [1, 99, 2]);
    }

    #[test]
    fn releasing_a_scope_stops_only_its_subscriptions() {
        let bus = EventBus::new();
        let one = Rc::new(Cell::new(0));
        let two = Rc::new(Cell::new(0));
        let (first, second) = (one.clone(), two.clone());
        let _leaf_one = bus.subscribe_in::<Fact>(
            ScopeId(1),
            Rc::new(move |_: &Fact| first.set(first.get() + 1)),
        );
        let _leaf_two = bus.subscribe_in::<Fact>(
            ScopeId(2),
            Rc::new(move |_: &Fact| second.set(second.get() + 1)),
        );
        bus.publish(Fact(1));
        bus.drain();
        assert_eq!((one.get(), two.get()), (1, 1));
        bus.release(ScopeId(1));
        bus.publish(Fact(2));
        bus.drain();
        assert_eq!((one.get(), two.get()), (1, 2));
    }

    #[test]
    fn a_request_and_a_subscription_do_not_share_a_lane() {
        let bus = EventBus::new();
        let asked = Rc::new(Cell::new(0));
        let seen = Rc::new(Cell::new(0));
        let answer = asked.clone();
        bus.request::<Fact, u32>(Rc::new(move |fact: &Fact| {
            answer.set(fact.0);
            fact.0 + 1
        }));
        let observed = seen.clone();
        let _subscription = bus.subscribe::<Fact>(Rc::new(move |fact: &Fact| {
            observed.set(fact.0 * 10);
        }));
        assert_eq!(bus.ask::<Fact, u32>(&Fact(3)), Some(4));
        assert_eq!(asked.get(), 3);
        assert_eq!(seen.get(), 0, "asking is not publishing");
        bus.publish(Fact(3));
        bus.drain();
        assert_eq!(seen.get(), 30);
    }
}
