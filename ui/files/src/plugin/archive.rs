//! Archive commit adapter for retained workspace editors.

use octarium_ui_plugin::api::runtime::ArchiveCommit;

use crate::editor::ArchiveGuard;

pub(super) struct EditorArchiveCommit(pub(super) ArchiveGuard);

impl ArchiveCommit for EditorArchiveCommit {
    fn commit(self: Box<Self>) {
        ArchiveGuard::commit(self.0);
    }
}
