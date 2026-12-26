//! Platform-neutral native component registration seam.

use std::{any::Any, cell::RefCell, rc::Rc};

use serde_json::Value;

/// Type-erased handle to a platform-owned native view (e.g. `NSView`, `UIView`,
/// `HWND`, or `GtkWidget`) so `morino-plugin-sdk` stays completely free of OS
/// and GUI crate dependencies.
#[derive(Debug)]
pub struct NativeViewHandle(Box<dyn Any>);

impl NativeViewHandle {
    /// Wraps a platform native view handle.
    pub fn new<T: 'static>(handle: T) -> Self {
        Self(Box::new(handle))
    }

    /// Attempts to recover the concrete platform view handle `T`.
    pub fn downcast<T: 'static>(self) -> Result<T, Self> {
        match self.0.downcast::<T>() {
            Ok(value) => Ok(*value),
            Err(original) => Err(Self(original)),
        }
    }
}

/// Callback invoked by a plugin native view to emit events back to the host.
pub type NativeEventSink = Rc<dyn Fn(&str, Value)>;

/// Platform-neutral contract implemented by retained plugin-owned native views.
pub trait PluginNativeView {
    /// Returns the underlying platform view handle wrapped in [`NativeViewHandle`].
    fn native_handle(&self) -> NativeViewHandle;

    /// Applies one prop update received from NSH.
    fn set_prop(&mut self, name: &str, value: Option<&Value>);

    /// Handles one imperative command sent to the view.
    fn command(&mut self, _name: &str, _args: &Value) {}
}

/// Constructs one plugin-owned native view bound to an event callback.
pub type PluginNativeViewFactory = fn(NativeEventSink) -> Box<dyn PluginNativeView>;

/// Host-supplied registrar for platform-neutral plugin native views.
///
/// Hosts pass a `'static` callback wrapped in this registrar through
/// [`NativeComponentRegistrar`] so plugins register views without depending on
/// host-specific AppKit, UIKit, Win32, or GTK types.
#[derive(Clone)]
pub struct NativeViewRegistrar {
    register: Rc<RefCell<dyn FnMut(&'static str, PluginNativeViewFactory)>>,
}

impl NativeViewRegistrar {
    /// Creates a registrar backed by the host's view registration callback.
    pub fn new(register: Rc<RefCell<dyn FnMut(&'static str, PluginNativeViewFactory)>>) -> Self {
        Self { register }
    }

    /// Registers a retained plugin native view factory under `name`.
    pub fn register_view(&mut self, name: &'static str, make: PluginNativeViewFactory) {
        (self.register.borrow_mut())(name, make);
    }
}

/// Opaque wrapper around a platform `Components` or [`NativeViewRegistrar`] registry.
///
/// Plugins downcast to the host registry type (preferring the platform-neutral
/// [`NativeViewRegistrar`] whenever possible) so `morino-plugin-sdk` stays free
/// of platform dependencies.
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

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyView(u32);

    impl PluginNativeView for DummyView {
        fn native_handle(&self) -> NativeViewHandle {
            NativeViewHandle::new(self.0)
        }

        fn set_prop(&mut self, _name: &str, _value: Option<&Value>) {}
    }

    fn dummy_factory(_emit: NativeEventSink) -> Box<dyn PluginNativeView> {
        Box::new(DummyView(42))
    }

    #[test]
    fn native_view_handle_round_trips_and_preserves_on_mismatch() {
        let handle = NativeViewHandle::new(7_u64);
        let mismatched = handle.downcast::<String>().expect_err("type mismatch");
        assert_eq!(mismatched.downcast::<u64>().ok(), Some(7));
    }

    #[test]
    fn native_view_registrar_registers_through_opaque_registrar() {
        let recorded: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let recorded_sink = recorded.clone();
        let mut view_registrar = NativeViewRegistrar::new(Rc::new(RefCell::new(
            move |name: &'static str, make: PluginNativeViewFactory| {
                recorded_sink.borrow_mut().push(name);
                let view = make(Rc::new(|_, _| {}));
                assert_eq!(view.native_handle().downcast::<u32>().ok(), Some(42));
            },
        )));
        let mut opaque = NativeComponentRegistrar::new(&mut view_registrar);
        assert!(opaque.register_with::<NativeViewRegistrar>(|reg| {
            reg.register_view("test/native-view", dummy_factory);
        }));
        assert_eq!(*recorded.borrow(), vec!["test/native-view"]);
    }
}
