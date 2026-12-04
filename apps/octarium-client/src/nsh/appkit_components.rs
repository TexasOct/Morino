//! Register Octarium's retained native views with the NSH AppKit runner.

use std::rc::Rc;

use nsh_platform_macos::{Components, NativeComponent};
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use octarium_ui_sessions::composer::macos as composer;
use octarium_ui_surface::native_view::NativeView;
use octarium_ui_terminal::view as terminal;
use serde_json::Value;

pub(super) fn register(components: &Components) {
    #[cfg(all(target_arch = "aarch64", feature = "cef-browser"))]
    components.register(
        super::chromium::COMPONENT,
        Rc::new(|context| {
            Box::new(Component(super::chromium::native_host(
                move |name, value| {
                    context.emit(name, value);
                },
            )))
        }),
    );
    components.register(
        composer::NAME,
        Rc::new(|context| {
            Box::new(Component(composer::native_host(move |name, value| {
                context.emit(name, value);
            })))
        }),
    );
    components.register(
        terminal::COMPONENT,
        Rc::new(|context| {
            Box::new(Component(terminal::native_host_over_workspace(
                move |name, value| {
                    context.emit(name, value);
                },
            )))
        }),
    );
}

struct Component(Box<dyn NativeView>);

impl NativeComponent for Component {
    fn view(&self) -> Retained<NSView> {
        self.0.view()
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        self.0.set_prop(name, value);
    }

    fn command(&mut self, name: &str, args: &Value) {
        self.0.command(name, args);
    }
}
