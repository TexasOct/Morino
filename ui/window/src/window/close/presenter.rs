//! One foreground close decision, presented by the window.
//!
//! Whoever owns close custody supplies the decisions; this module owns when a
//! dialog may appear, which decision wins the foreground, and how the dialog
//! is mounted.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::I18n;

use super::{CloseDialogEntry, close_dialog};

/// The window's one locale signal for close copy.
pub type CloseCopy = ReadSignal<Rc<RefCell<I18n>>>;

/// What the close presenter needs from the owner of close custody.
pub trait CloseSource: Clone + 'static {
    /// The exact decision on screen. Equality keeps one dialog mounted.
    type Id: Copy + Eq + std::hash::Hash + 'static;

    /// Whether another foreground form (a naming or creation form) owns input,
    /// so no dialog may appear at all.
    fn suspended(&self) -> Memo<bool>;

    /// Whether the dialog may show while its actions stay disabled.
    fn blocked(&self) -> Memo<bool>;

    /// The decision to present now, in the owner's priority order.
    fn foreground(&self) -> Option<Self::Id>;

    /// Everything the dialog needs for one decision.
    fn entry(&self, id: Self::Id) -> CloseDialogEntry;
}

/// Present the owner's one foreground close decision.
pub fn close_presenter<S: CloseSource>(source: S, copy: CloseCopy) -> impl IntoElement {
    let blocked = source.blocked();
    let suspended = source.suspended();
    let foreground = source.clone();
    let top = computed(move || {
        if suspended.get() {
            return None;
        }
        foreground.foreground()
    });
    close_dialog(top, blocked, copy, move |id| source.entry(id))
}
