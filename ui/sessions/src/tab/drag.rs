//! Retain the source leaf's Sessions selection after moving a Dock tab.
use octarium_api::SessionKey;

/// An outer `None` keeps the selection. An inner `None` clears it.
pub fn source_selection_after_drag<'a>(
    selected: Option<&SessionKey>,
    moved_session: Option<&SessionKey>,
    moved_selection: bool,
    source_fallback: Option<&'a SessionKey>,
    mut remaining: impl DoubleEndedIterator<Item = &'a SessionKey>,
) -> Option<Option<SessionKey>> {
    if moved_selection && let Some(fallback) = source_fallback {
        return Some(Some(fallback.clone()));
    }
    if selected.is_some() && selected == moved_session {
        return Some(remaining.next_back().cloned());
    }
    None
}
