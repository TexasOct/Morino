//! Narrow backend ports by type, with no hand-written closure plumbing.

use std::{
    any::{Any, TypeId},
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
};

/// A type-keyed bag of shared services.
///
/// Feature plugins ask for the concrete port they need
/// (`host.service::<FilesService>()`); the composition root registers the
/// adapter once. No `provide_context` chain and no erased state table.
#[derive(Clone, Default)]
pub struct ServiceContainer {
    services: Rc<RefCell<HashMap<TypeId, Rc<dyn Any>>>>,
}

impl ServiceContainer {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one service, returning the previous value of the same type.
    pub fn register<T: 'static>(&self, service: Rc<T>) -> Option<Rc<T>> {
        let previous = self
            .services
            .borrow_mut()
            .insert(TypeId::of::<T>(), service);
        previous.and_then(|previous| previous.downcast::<T>().ok())
    }

    pub fn service<T: 'static>(&self) -> Option<Rc<T>> {
        self.services
            .borrow()
            .get(&TypeId::of::<T>())
            .cloned()
            .and_then(|service| service.downcast::<T>().ok())
    }

    pub fn contains<T: 'static>(&self) -> bool {
        self.services.borrow().contains_key(&TypeId::of::<T>())
    }

    pub fn remove<T: 'static>(&self) -> Option<Rc<T>> {
        self.services
            .borrow_mut()
            .remove(&TypeId::of::<T>())
            .and_then(|service| service.downcast::<T>().ok())
    }

    pub fn len(&self) -> usize {
        self.services.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.services.borrow().is_empty()
    }
}
