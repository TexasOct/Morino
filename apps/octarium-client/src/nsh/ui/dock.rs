//! Client registrations for the shared Dock.
//!
//! `octarium_ui_window::dock` owns the pane card, the tab strip, the add-menu
//! contract, the retained body registry, the projection and the splitter
//! handles. This module only supplies what those seams need from the client:
//! which body factories exist, which tab rows and commands a leaf has, and
//! which close decision is in the foreground.
pub(crate) mod body;
mod card;
pub(crate) mod confirmation;
pub(super) mod content;
pub(crate) mod projection;
pub(crate) mod tabs;

pub(super) use card::pane_card;
