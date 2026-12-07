//! One adapter per built-in Dock kind.
//!
//! Each adapter forwards tab presentation to the feature crate that owns the
//! resource and the kind's window policy to the client callbacks in the parent
//! module. Adapters hold no state: the window's own view is the host.
mod browser;
mod file;
mod git;
mod session;
mod terminal;

use octarium_ui_window::window::tab::TabKind;

/// The built-in kinds in registration order. That order decides the session,
/// terminal, file order of close summaries.
pub(super) fn builtins() -> [Box<dyn TabKind>; 5] {
    [
        Box::new(session::Session),
        Box::new(terminal::Terminal),
        Box::new(file::File),
        Box::new(browser::Browser),
        Box::new(git::Git),
    ]
}
