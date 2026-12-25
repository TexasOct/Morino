//! Retained native views mounted by either desktop host.
//!
//! The NSH tree names a component; the host resolves that name to one retained
//! AppKit view and forwards props and commands to it. The views live here
//! because they are the client's platform code: they own `NSResponder` and
//! `NSTextInputClient` behavior, drawing and the pasteboard. Feature crates
//! supply only the platform-neutral protocol they speak: a bounded terminal
//! frame with input commands, or one serialized composer proposal with editor
//! events. Nothing here holds a session, controller, runtime or daemon handle.

use std::rc::Rc;

use serde_json::Value;

mod view;

#[cfg(target_arch = "aarch64")]
pub(crate) mod chromium;
pub mod composer;
pub mod terminal;

pub use view::NativeView;

/// Emits a native component event to the mounted node.
pub(crate) type EventSink = Rc<dyn Fn(&str, Value)>;

/// Builds one retained view at mount time for a component name.
pub(crate) type NativeViewFactory = fn(EventSink) -> Box<dyn NativeView>;

/// Host adapter that registers retained views on its platform component set.
pub(crate) trait NativeComponentRegistry {
    fn register_view(&self, name: &'static str, make: NativeViewFactory);
}

/// Registers every retained native view both desktop hosts mount.
pub(crate) fn register_components(registry: &impl NativeComponentRegistry) {
    #[cfg(target_arch = "aarch64")]
    registry.register_view(chromium::CHROMIUM_COMPONENT, |events| {
        chromium::native_host(move |name, value| {
            events(name, value);
        })
    });
    registry.register_view(composer::NATIVE_COMPONENT, |events| {
        composer::native_host(move |name, value| {
            events(name, value);
        })
    });
    registry.register_view(morino_ui_terminal::view::COMPONENT, |events| {
        terminal::native_host_over_workspace(move |name, value| {
            events(name, value);
        })
    });
}
