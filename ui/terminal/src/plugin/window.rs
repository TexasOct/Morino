//! Window-plugin lifecycle implementation for `TerminalWindowState`.

use octarium_ui_plugin::api::window::WindowFeature;

use crate::window::TerminalWindowState;

impl<C: Clone + PartialEq + 'static> WindowFeature for TerminalWindowState<C> {
    fn id(&self) -> &'static str {
        "terminal"
    }

    fn blocks_navigation(&self) -> bool {
        self.mounts.composing().get()
    }
}
