//! Window-plugin lifecycle implementation for `SessionsWindowState`.

use octarium_ui_plugin::api::window::WindowFeature;

use crate::window::SessionsWindowState;

impl WindowFeature for SessionsWindowState {
    fn id(&self) -> &'static str {
        "sessions"
    }

    fn blocks_navigation(&self) -> bool {
        self.hosts
            .with(|hosts| hosts.iter().any(|host| host.composer.composing().get()))
    }
}
