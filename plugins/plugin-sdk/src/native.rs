//! Platform-neutral native component registration seam.

use std::any::Any;

/// Opaque wrapper around a platform `Components` registry (AppKit, UIKit, or GPUI).
///
/// Plugins downcast to the host platform registry type inside their own
/// target-gated `#[cfg(...)]` blocks so `morino-plugin-sdk` stays free of
/// platform dependencies.
pub struct NativeComponentRegistrar<'a> {
    target: &'a mut dyn Any,
}

impl<'a> NativeComponentRegistrar<'a> {
    /// Wraps a mutable reference to a platform component registry.
    pub fn new(target: &'a mut dyn Any) -> Self {
        Self { target }
    }

    /// Attempts to downcast the underlying platform registry to `T`.
    pub fn downcast_mut<T: 'static>(&mut self) -> Option<&mut T> {
        self.target.downcast_mut::<T>()
    }

    /// Invokes `f` when the underlying platform registry has type `T`.
    pub fn register_with<T: 'static>(&mut self, f: impl FnOnce(&mut T)) -> bool {
        let Some(registry) = self.downcast_mut::<T>() else {
            return false;
        };
        f(registry);
        true
    }
}
