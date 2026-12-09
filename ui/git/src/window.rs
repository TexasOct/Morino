//! What a Git view reads and asks of the window that hosts it.

use std::{path::PathBuf, rc::Rc};

use nsh_core::prelude::{Memo, Prop};
use octarium_ui_plugin::bus::EventBus;
use octarium_ui_window::{dock::tiling::LeafId, pane::PaneItem};

use crate::reader::GitView;

/// A working tree the pane points at, for the window to open or select.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenWorktree(pub PathBuf);

/// A commit or graph tab the pane admits, for the window to place.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenTab(pub PaneItem);

/// Expand the leaf this pane is mounted in, or restore it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToggleMaximized;

/// Everything a Git view reads, and the bus it asks through.
///
/// The window builds this per mount, so the view holds facts and a bus rather
/// than the window itself.
#[derive(Clone)]
pub struct GitWindow {
    pub model: Prop<GitView>,
    pub composing: Memo<bool>,
    pub submit: crate::view::git::Submit,
    pub active: Memo<bool>,
    pub maximized: Memo<bool>,
    pub selected: Memo<Option<PaneItem>>,
    pub leaf: LeafId,
    pub connected: bool,
    pub bus: Rc<EventBus>,
}

impl GitWindow {
    /// Ask the window to expand or restore this pane's leaf.
    pub fn toggle_maximized(&self) {
        self.bus.send(ToggleMaximized);
    }

    /// Ask the window to open a working tree as a workspace.
    pub fn open_worktree(&self, path: PathBuf) {
        self.bus.send(OpenWorktree(path));
    }

    /// Ask the window to place one of this pane's tabs.
    pub fn open_tab(&self, item: PaneItem) {
        self.bus.send(OpenTab(item));
    }
}
