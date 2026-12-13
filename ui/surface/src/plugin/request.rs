//! Typed request/answer lane next to the event bus.
//!
//! A request has exactly one handler: asking is a synchronous question with an
//! answer, not a broadcast. Registration is by the question's type, so both
//! sides agree on a small struct and neither imports the other's crate.

use std::{
    any::{Any, TypeId},
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
};

type Registered = Box<dyn Any>;

/// One handler per question type; a second registration replaces the first.
#[derive(Clone, Default)]
pub struct RequestBus {
    handlers: Rc<RefCell<HashMap<TypeId, Registered>>>,
}

impl RequestBus {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register the one handler that answers `E`.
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
    /// The handler is cloned out before it runs, so it may register another
    /// handler or ask while answering.
    pub fn ask<E: 'static, R: 'static>(&self, question: &E) -> Option<R> {
        let handler = {
            let handlers = self.handlers.borrow();
            handlers
                .get(&TypeId::of::<E>())?
                .downcast_ref::<Rc<dyn Fn(&E) -> R>>()?
                .clone()
        };
        Some(handler(question))
    }

    /// Withdraw the handler for `E`; true when one was there.
    pub fn withdraw<E: 'static>(&self) -> bool {
        self.handlers
            .borrow_mut()
            .remove(&TypeId::of::<E>())
            .is_some()
    }

    pub fn len(&self) -> usize {
        self.handlers.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.handlers.borrow().is_empty()
    }
}
