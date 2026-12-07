//! Single-threaded window plugin lifecycle and navigation checks.

use octarium_api::WorkspaceKey;

pub trait WindowFeature {
    fn id(&self) -> &'static str;

    fn blocks_navigation(&self) -> bool {
        false
    }

    fn on_poll(&mut self) {}

    fn on_workspace_selected(&mut self, _workspace: Option<&WorkspaceKey>) {}

    fn on_shutdown(&mut self) {}
}
