//! Archive commit adapter for retained workspace editors.

use crate::editor::ArchiveGuard;

pub(super) fn commit(guard: ArchiveGuard) -> Box<dyn FnOnce()> {
    Box::new(move || ArchiveGuard::commit(guard))
}
