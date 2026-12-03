//! Retained AppKit views mounted by either macOS host.

use objc2::rc::Retained;
use objc2_app_kit::NSView;
use serde_json::Value;

/// A control owns its view and handles props and commands. The host owns
/// placement and supplies the event callback when constructing the control.
pub trait NativeView {
    fn view(&self) -> Retained<NSView>;
    fn set_prop(&mut self, name: &str, value: Option<&Value>);
    fn command(&mut self, _name: &str, _args: &Value) {}
}
