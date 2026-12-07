//! Kind-agnostic registry for built-in Dock tab behavior.
//!
//! The table itself is owned by the app's built-in tab adapters and installed
//! once at window startup. This module only stores and looks it up; it names no
//! feature and no concrete kind.

use super::tabs::TabBehavior;
pub(crate) use super::tabs::*;

thread_local! {
    static INSTALLED: std::cell::Cell<Option<&'static [TabBehavior]>> = const { std::cell::Cell::new(None) };
}

/// Install the built-in table once. Later calls are ignored.
pub(crate) fn install(entries: &'static [TabBehavior]) {
    INSTALLED.with(|slot| {
        if slot.get().is_none() {
            slot.set(Some(entries));
        }
    });
}

pub(crate) fn installed() -> Option<&'static [TabBehavior]> {
    INSTALLED.with(std::cell::Cell::get)
}
