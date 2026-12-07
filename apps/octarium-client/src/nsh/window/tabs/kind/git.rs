//! Git windows: a Dock-local tab that owns no backend close job.
use std::any::Any;

use octarium_ui_window::window::tab::{Tab, TabKind};

/// The built-in Git kind.
pub(super) struct Git;

impl TabKind for Git {
    fn id(&self) -> &'static str {
        octarium_ui_git::view::git::tab::KIND.id()
    }

    fn tab<'a>(
        &self,
        identity: &'a dyn Any,
        host: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Tab + 'a>> {
        octarium_ui_git::view::git::tab::KIND.tab(identity, host)
    }

    fn requires_backend(&self) -> bool {
        octarium_ui_git::view::git::tab::KIND.requires_backend()
    }

    fn merge_key(&self, identity: &dyn Any) -> Option<String> {
        octarium_ui_git::view::git::tab::KIND.merge_key(identity)
    }
}
