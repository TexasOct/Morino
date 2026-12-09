//! Feature-owned state and contributions, kept opaque to the window.
//!
//! The window knows a slot exists and who may read it; it never names the
//! feature type stored inside, so a store can move into its owning crate
//! without touching the window or the client's model.

use std::any::Any;

use nsh_core::element::reactive::Owner;

/// One feature's store, type-erased.
///
/// Only the crate that registered the value downcasts it back; the window only
/// moves the box and never inspects it.
pub trait StoreSlot: Any {
    fn as_any(&self) -> &dyn Any;
}

impl<T: Any> StoreSlot for T {
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The window's opaque store table.
#[derive(Default)]
pub struct StoreSlots(Vec<Box<dyn StoreSlot>>);

impl StoreSlots {
    pub fn insert<T: Any>(&mut self, value: T) {
        self.0.push(Box::new(value));
    }

    /// The owning crate asks for its own type; a miss means the slot is absent
    /// rather than that another feature was consulted.
    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0
            .iter()
            .find_map(|slot| slot.as_any().downcast_ref::<T>())
    }
}

/// Creates one feature's store for a newly mounted window.
///
/// The feature crate supplies the factory, so the client can hold the store
/// without naming its type: it calls [`StoreSlotFactory::create`] and keeps the
/// box in [`StoreSlots`]. Only the client owns reactivity, so the factory
/// receives the window's owner instead of creating its own.
pub trait StoreSlotFactory {
    fn create(&self, owner: &Owner) -> Box<dyn StoreSlot>;
}

/// Removes the contribution it guards when dropped.
///
/// A registration that carries one collapses with its owner; a registration
/// without one would leak across a mount cycle.
pub struct Disposer(Option<Box<dyn FnOnce()>>);

impl Disposer {
    pub fn new(remove: impl FnOnce() + 'static) -> Self {
        Self(Some(Box::new(remove)))
    }

    /// Runs the removal now instead of at drop, for an owner that wants the
    /// ordering.
    pub fn dispose(mut self) {
        if let Some(remove) = self.0.take() {
            remove();
        }
    }
}

impl Drop for Disposer {
    fn drop(&mut self) {
        if let Some(remove) = self.0.take() {
            remove();
        }
    }
}
