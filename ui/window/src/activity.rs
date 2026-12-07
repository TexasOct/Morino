//! Window-level tab foreground observation and re-exported activity ledger types.

pub use crate::window::tab::activity::{self, Indicator, Ledger};
use nsh_core::{
    element::{desktop, lifecycle},
    platform::Lifecycle,
    prelude::{Signal, batch, effect},
};

pub fn observe_tab_foreground(foreground: Signal<bool>, revision: Signal<u64>) {
    effect(move || {
        let active = lifecycle() == Lifecycle::Active
            && desktop::window_state()
                .is_some_and(|window| window.focused && window.visible && !window.minimized);
        if foreground.get_untracked() != active {
            batch(|| {
                revision.update(|value| *value += 1);
                foreground.set(active);
            });
        }
    });
}
