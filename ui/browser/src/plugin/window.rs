//! Window-plugin lifecycle implementation for `BrowserWindowState`.

use octarium_ui_plugin::api::window::WindowFeature;

use crate::window::BrowserWindowState;

impl WindowFeature for BrowserWindowState {
    fn id(&self) -> &'static str {
        "browser"
    }
}
