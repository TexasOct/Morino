//! Feature-owned state, kept opaque to the window and the client.
//!
//! A feature crate registers a factory with its window plugin; the client owns
//! the reactive owner and creates the store under it. Neither side names the
//! other's type: the window moves a `dyn StoreSlot`, and only the owning crate
//! downcasts it back.

use std::any::Any;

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
        self.insert_boxed(Box::new(value));
    }

    pub fn insert_boxed(&mut self, slot: Box<dyn StoreSlot>) {
        self.0.push(slot);
    }

    /// The owning crate asks for its own type; a miss means the slot is absent
    /// rather than that another feature was consulted.
    ///
    /// The box is dereferenced first: [`StoreSlot`] is blanket-implemented for
    /// every `Any`, so `Box<dyn StoreSlot>` would otherwise answer as itself.
    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0
            .iter()
            .find_map(|slot| (**slot).as_any().downcast_ref::<T>())
    }
}

/// Creates one feature's store for a mounted window.
///
/// The feature crate supplies the factory, so the client can hold the store
/// without naming its type. The client runs [`StoreSlotFactory::create`] under
/// the window's owner, which is why reactivity never enters a `Send + Sync`
/// handle: the factory itself holds no signal.
pub trait StoreSlotFactory {
    fn create(&self) -> Box<dyn StoreSlot>;
}
