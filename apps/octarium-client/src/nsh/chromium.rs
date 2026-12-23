//! Connect the browser component to the desktop host's native view interface.
use objc2::{MainThreadMarker, rc::Retained};
use objc2_app_kit::NSView;
use octarium_ui_browser::chromium::{self, Component};
pub(super) use octarium_ui_browser::chromium::{CHROMIUM_COMPONENT, shutdown};
use serde_json::Value;

use super::native::NativeView;
use crate::persistence::preferences::client_directory;

pub(super) fn prepare(mtm: MainThreadMarker, gpui: bool) -> Result<(), &'static str> {
    chromium::prepare(mtm, gpui, &client_directory())
}

pub(super) fn native_host(emit: impl Fn(&str, Value) + 'static) -> Box<dyn NativeView> {
    Box::new(chromium::native_host(emit))
}

impl NativeView for Component {
    fn view(&self) -> Retained<NSView> {
        Component::view(self)
    }

    fn set_prop(&mut self, name: &str, value: Option<&Value>) {
        Component::set_prop(self, name, value);
    }

    fn command(&mut self, name: &str, args: &Value) {
        Component::command(self, name, args);
    }
}
