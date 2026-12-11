//! What the Git plugin reads and commands from its client.
//!
//! The plugin never sees the window. Everything it needs from the client
//! arrives as owned closures when the plugin is built: facts, localized copy,
//! the callback that admits a Git intent, and the window actions Git cannot
//! perform in its own view.

use std::path::Path;

use nsh_core::prelude::Memo;

use crate::view::git::{GitCopy, Submit, tab::GitTab};

/// The client services one Git plugin reads and commands.
#[derive(Clone)]
pub struct GitServices {
    /// Whether the client is connected.
    pub connected: std::rc::Rc<dyn Fn() -> bool>,
    /// Localized copy for the Git views.
    pub copy: GitCopy,
    /// Whether the hosting leaf is active.
    pub active: std::rc::Rc<dyn Fn() -> Memo<bool>>,
    /// Whether the hosting leaf is maximized.
    pub maximized: std::rc::Rc<dyn Fn() -> Memo<bool>>,
    /// Whether composition is active in the hosting leaf.
    pub composing: std::rc::Rc<dyn Fn() -> Memo<bool>>,
    /// The callback that admits one Git intent.
    pub submit: Submit,
    /// Place one Git tab in the hosting leaf.
    pub open_tab: std::rc::Rc<dyn Fn(GitTab)>,
    /// Open or select a working tree as a workspace.
    pub open_worktree: std::rc::Rc<dyn Fn(&Path)>,
    /// Expand the hosting leaf, or restore it.
    pub toggle_maximized: std::rc::Rc<dyn Fn()>,
}
