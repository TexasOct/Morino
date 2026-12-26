//! Retained native views mounted by either desktop host.
//!
//! The NSH tree names a component; the host resolves that name to one retained
//! AppKit view and forwards props and commands to it. The views live here
//! because they are the client's platform code: they own `NSResponder` and
//! `NSTextInputClient` behavior, drawing and the pasteboard. Feature crates
//! supply only the platform-neutral protocol they speak: a bounded terminal
//! frame with input commands, or one serialized composer proposal with editor
//! events. Plugins can also register their own platform-neutral native views
//! through `morino-plugin-sdk`'s `NativeComponentRegistrar`.

use std::rc::Rc;

use morino_plugin_sdk::{
    NativeComponentRegistrar,
    native::{NativeEventSink, NativeViewRegistrar, PluginNativeView, PluginNativeViewFactory},
};
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use serde_json::Value;

mod view;

pub mod composer;
pub mod terminal;

pub use view::NativeView;

/// Emits a native component event to the mounted node.
pub(crate) type EventSink = NativeEventSink;

/// Builds one retained view at mount time for a component name.
pub(crate) type NativeViewFactory = Rc<dyn Fn(EventSink) -> Box<dyn NativeView>>;

/// Host adapter that registers retained views on its platform component set.
pub(crate) trait NativeComponentRegistry {
    fn register_view(&self, name: &'static str, make: NativeViewFactory);
}

struct PluginNativeViewAdapter(Box<dyn PluginNativeView>);

impl NativeView for PluginNativeViewAdapter {
    fn view(&self) -> Retained<NSView> {
        self.0
            .native_handle()
            .downcast::<Retained<NSView>>()
            .expect("macOS plugin native view must supply Retained<NSView>")
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        self.0.set_prop(name, value);
    }

    fn command(&mut self, name: &str, args: &Value) {
        self.0.command(name, args);
    }
}

/// Registers every retained native view both desktop hosts mount.
pub(crate) fn register_components(registry: &impl NativeComponentRegistry) {
    registry.register_view(
        composer::NATIVE_COMPONENT,
        Rc::new(|events| {
            composer::native_host(move |name, value| {
                events(name, value);
            })
        }),
    );
    registry.register_view(
        morino_ui_terminal::view::COMPONENT,
        Rc::new(|events| {
            terminal::native_host_over_workspace(move |name, value| {
                events(name, value);
            })
        }),
    );

    let collected: Rc<std::cell::RefCell<Vec<(&'static str, PluginNativeViewFactory)>>> =
        Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = collected.clone();
    let mut view_registrar = NativeViewRegistrar::new(Rc::new(std::cell::RefCell::new(
        move |name: &'static str, make: PluginNativeViewFactory| {
            sink.borrow_mut().push((name, make));
        },
    )));
    let mut registrar = NativeComponentRegistrar::new(&mut view_registrar);
    crate::bridge::plugins::register_native_components(&mut registrar);
    for (name, make) in collected.borrow_mut().drain(..) {
        registry.register_view(
            name,
            Rc::new(move |events| Box::new(PluginNativeViewAdapter(make(events)))),
        );
    }
}
