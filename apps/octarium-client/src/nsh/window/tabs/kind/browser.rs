//! Browser windows: a Dock-local tab with no backend close job.
use std::any::Any;

use octarium_api::WorkspaceKey;
use octarium_ui_window::{
    pane::PaneItem,
    window::tab::{Tab, TabHost, TabKind},
};

use crate::nsh::window::tabs::client;

/// The built-in Browser kind.
pub(super) struct Browser;

impl TabKind for Browser {
    fn id(&self) -> &'static str {
        octarium_ui_browser::tab::KIND.id()
    }

    fn tab<'a>(
        &self,
        identity: &'a dyn Any,
        host: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Tab + 'a>> {
        octarium_ui_browser::tab::KIND.tab(identity, host)
    }

    fn requires_backend(&self) -> bool {
        octarium_ui_browser::tab::KIND.requires_backend()
    }

    fn merge_key(&self, identity: &dyn Any) -> Option<String> {
        octarium_ui_browser::tab::KIND.merge_key(identity)
    }

    /// A closed Browser tab drops the URL saved for it.
    fn local_close(&self, host: &dyn TabHost, item: &PaneItem, workspace: &WorkspaceKey) {
        let (Some(state), Some(id)) = (client(host), item.as_browser()) else {
            return;
        };
        state.browser_window().urls.update(|urls| {
            urls.remove(&(workspace.clone(), id.clone()));
        });
    }
}
