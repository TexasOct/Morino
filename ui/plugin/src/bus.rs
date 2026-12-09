//! A typed event bus: a feature asks, the window answers.
//!
//! A feature view should not hold the window in order to ask it for something.
//! The window registers one handler per event type here; a feature emits the
//! event and reads the answer. Registration is by type, so the two sides agree on
//! a small struct instead of a trait with an implementation in the window.

use std::{
    any::{Any, TypeId},
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
};

type Registered = Box<dyn Any>;

/// Handlers the window registered, keyed by the event they answer.
///
/// One handler per event type: a second registration replaces the first, so a
/// rebuilt window cannot leave two answers for one question. Handlers are
/// single-threaded, like the window that owns them.
#[derive(Default)]
pub struct EventBus {
    handlers: RefCell<HashMap<TypeId, Registered>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register the handler for `E`. Replaces any previous one.
    pub fn register<E: 'static, R: 'static>(&self, handler: Rc<dyn Fn(&E) -> R>) {
        self.handlers
            .borrow_mut()
            .insert(TypeId::of::<E>(), Box::new(handler));
    }

    /// Whether anything answers `E`.
    pub fn answers<E: 'static>(&self) -> bool {
        self.handlers.borrow().contains_key(&TypeId::of::<E>())
    }

    /// Emit one event and take the answer.
    ///
    /// The handler is cloned out of the table before it runs, so a handler may
    /// register another handler or emit while it answers.
    pub fn emit<E: 'static, R: 'static>(&self, event: &E) -> Option<R> {
        let handler = {
            let handlers = self.handlers.borrow();
            handlers
                .get(&TypeId::of::<E>())?
                .downcast_ref::<Rc<dyn Fn(&E) -> R>>()?
                .clone()
        };
        Some(handler(event))
    }

    /// Emit a command whose answer nobody reads.
    pub fn send<E: 'static>(&self, event: E) {
        drop(self.emit::<E, ()>(&event));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    struct Ask(u32);
    struct Command(&'static str);

    #[test]
    fn a_registered_handler_answers_its_event_and_nothing_else() {
        let bus = EventBus::new();
        assert!(!bus.answers::<Ask>());
        assert_eq!(bus.emit::<Ask, u32>(&Ask(2)), None);
        bus.register::<Ask, u32>(Rc::new(|ask: &Ask| ask.0 * 2));
        assert!(bus.answers::<Ask>());
        assert_eq!(bus.emit::<Ask, u32>(&Ask(2)), Some(4));
        assert!(!bus.answers::<Command>());
    }

    #[test]
    fn a_second_registration_replaces_the_first() {
        let bus = EventBus::new();
        bus.register::<Ask, u32>(Rc::new(|_: &Ask| 1));
        bus.register::<Ask, u32>(Rc::new(|_: &Ask| 2));
        assert_eq!(bus.emit::<Ask, u32>(&Ask(0)), Some(2));
    }

    #[test]
    fn a_command_runs_without_an_answer() {
        let bus = EventBus::new();
        let seen = Rc::new(Cell::new(0));
        let recorded = seen.clone();
        bus.register::<Command, ()>(Rc::new(move |command: &Command| {
            recorded.set(command.0.len() as u32);
        }));
        bus.send(Command("open"));
        assert_eq!(seen.get(), 4);
        // An unregistered command is a no-op, not a panic.
        bus.send(Ask(1));
    }

    #[test]
    fn a_handler_may_emit_while_it_answers() {
        let bus = Rc::new(EventBus::new());
        let seen = Rc::new(Cell::new(0));
        let inner = bus.clone();
        let recorded = seen.clone();
        bus.register::<Command, ()>(Rc::new(move |command: &Command| {
            recorded.set(command.0.len() as u32);
        }));
        bus.register::<Ask, u32>(Rc::new(move |ask: &Ask| {
            inner.send(Command("nested"));
            ask.0 + 1
        }));
        assert_eq!(bus.emit::<Ask, u32>(&Ask(1)), Some(2));
        assert_eq!(seen.get(), 6, "the nested command ran");
    }
}
