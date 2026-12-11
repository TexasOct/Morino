//! The client's built-in Dock features and the window facts they read.
//!
//! Each feature in its own crate owns its window policy; this module only
//! declares what the client's window answers through the shared feature
//! contract.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::ReadSignal;

mod hosts;
pub(crate) mod pane;
pub(crate) mod persistence;

/// The app's one shell copy, handed to tab presentation.
pub(crate) type TabCopy = ReadSignal<Rc<RefCell<octarium_i18n::I18n>>>;

/// The client's one answer for a close that has no backend owner.
pub(crate) fn unsupported_close() -> String {
    "Unsupported close kind".into()
}
