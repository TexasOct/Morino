//! Dock presentation over window-owned topology, placement, pane and close values.
pub(crate) mod body;
mod card;
pub(super) use card::pane_card;
pub(crate) mod confirmation;
pub(super) mod content;
pub(crate) mod projection;
pub(crate) mod tabs;
