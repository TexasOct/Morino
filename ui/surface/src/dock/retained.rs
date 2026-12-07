//! Window-scoped content mounted in the flat Dock layer.
use nsh_core::prelude::AnyElement;

/// The content side of a Dock tab kind. Its window adapter supplies placement
/// and focus; the kind owns the keyed rows and decides when to release them.
///
/// Hiding or moving a row only changes its projection. The kind can keep a
/// row alive after it loses placement (for example while IME is composing).
/// Dropping the row from the kind's keyed source runs its mount cleanup.
pub trait RetainedContent {
    type Reclaim<'a>;

    /// Decide whether a retirement candidate may be removed from its source.
    fn can_reclaim(candidate: Self::Reclaim<'_>) -> bool;

    /// Mount this kind's bodies as peers of the pane cards and Dock overlays.
    fn mount(self) -> AnyElement;
}
