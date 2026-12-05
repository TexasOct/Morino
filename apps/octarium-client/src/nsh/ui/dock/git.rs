//! Git feature wiring for the dock: how a Git window opens and how a linked
//! worktree becomes an application workspace. The window layer stays generic.
use std::rc::Rc;

use nsh_core::prelude::*;

use crate::nsh::window::{ViewState, pane::item::PaneItem};

/// Open (or retarget) the Git window for `scope`.
pub(in crate::nsh) fn tile_opener(state: &ViewState) -> octarium_ui_git::view::git::tiled::Open {
    use octarium_ui_git::view::git::tab::GitTab;

    let state = state.clone();
    Rc::new(move |scope, target| {
        if state.connection.is_some()
            && let Some(tab) = state
                .model
                .with_untracked(|m| GitTab::admit(&m.git, scope, target))
        {
            state.open_tab(PaneItem::git_tab(tab));
        }
    })
}

/// Whether this tab is a Git window.
pub(in crate::nsh) fn has_tab(item: &PaneItem) -> bool {
    item.as_git().is_some()
}

/// Open a linked worktree the Git pane created as an application workspace.
/// It reuses the same validated registration as "Add Project Folder".
pub(in crate::nsh) fn workspace_open(
    state: &ViewState,
    drawer: Signal<bool>,
) -> octarium_ui_git::view::git::GitWorkspaceOpen {
    let opening = state.clone();
    octarium_ui_git::view::git::GitWorkspaceOpen(Rc::new(move |path| {
        opening.register_project(path, drawer);
        Ok(())
    }))
}
