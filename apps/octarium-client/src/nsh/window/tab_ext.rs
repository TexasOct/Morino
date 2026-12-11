//! Kernel tab accessors the client still needs while features migrate.
//!
//! A tab carries only its key and an opaque payload. These helpers let the
//! client read a payload through the owning feature's public type without
//! bringing back a client-wide tab enum.

use octarium_domain::workspace::WorkspaceFileId;
use octarium_ui_window::plugin::TabItem;

pub(crate) trait TabExt {
    /// The file this tab stands for, when it is Files' tab.
    fn as_file(&self) -> Option<&WorkspaceFileId>;
    /// The Git payload, when it is Git's tab.
    fn as_git(&self) -> Option<&octarium_ui_git::view::git::tab::GitTab>;
}

impl TabExt for TabItem {
    fn as_file(&self) -> Option<&WorkspaceFileId> {
        self.payload::<octarium_ui_files::plugin::kernel::FileTabData>()
            .map(|data| &data.file)
    }

    fn as_git(&self) -> Option<&octarium_ui_git::view::git::tab::GitTab> {
        self.payload::<octarium_ui_git::view::git::tab::GitTab>()
    }
}
