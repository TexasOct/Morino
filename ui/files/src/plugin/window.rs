//! Window-plugin lifecycle implementation for `FilesWindowState`.

use octarium_ui_plugin::api::window::WindowFeature;

use crate::window::FilesWindowState;

impl WindowFeature for FilesWindowState {
    fn id(&self) -> &'static str {
        "files"
    }

    fn blocks_navigation(&self) -> bool {
        self.composing.get() || self.activating.get()
    }
}
