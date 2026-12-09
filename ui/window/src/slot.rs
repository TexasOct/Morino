//! Feature-owned state and contributions, kept opaque to the window.
//!
//! The window knows a slot exists and who may read it; it never names the
//! feature type stored inside, so a store can move into its owning crate
//! without touching the window or the client's model.

use nsh_core::element::reactive::Owner;

pub use octarium_ui_plugin::slot::{StoreSlot, StoreSlotFactory, StoreSlots};

/// Creates one store per registered factory, all owned by the window.
///
/// The client calls this once, before the first frame: a store created later
/// would miss the frame that named it, and a store created outside the owner
/// would outlive the window it was built for.
pub fn create_stores(factories: &[Box<dyn StoreSlotFactory>], owner: &Owner) -> StoreSlots {
    let mut slots = StoreSlots::default();
    for factory in factories {
        slots.insert_boxed(owner.run(|| factory.create()));
    }
    slots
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
