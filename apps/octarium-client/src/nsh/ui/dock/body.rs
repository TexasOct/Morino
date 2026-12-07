//! Dock body factories selected by the tab kind.

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_ui_browser::tab::KIND as BROWSER_KIND;
use octarium_ui_git::view::git::tab::{self, GitPaneItem};
use octarium_ui_window::window::tab::TabKind;

use crate::nsh::window::{
    ViewState,
    pane::{item::PaneItem, projection::Pane},
    tabs::TabCopy,
};

type Body = fn(ViewState, PaneItem, TabCopy, Memo<bool>) -> AnyElement;

pub(super) fn mount_for(kind: &str) -> Option<Body> {
    let mounts = [
        (
            &BROWSER_KIND as &dyn TabKind,
            octarium_ui_browser::view::browser::mount::<ViewState> as Body,
        ),
        (&tab::KIND, git),
    ];
    mounts
        .into_iter()
        .find_map(|(tab, mount)| (tab.id() == kind).then_some(mount))
}

/// Build the Git window body for `item`, mounting its registered Dock page.
fn git(state: ViewState, item: PaneItem, copy: TabCopy, _interactive: Memo<bool>) -> AnyElement {
    use octarium_ui_git::view::git::{
        GIT_DOCK, GitDockProps, tiled::TileControls, unavailable_submit,
    };

    if item.as_git().is_none() {
        return view().into_element();
    }
    let leaf = state.leaf_id();
    let maximized = computed(move || state.maximized_leaf.get() == Some(leaf));
    // The Dock mounts one body per kind and keeps it mounted while the
    // selected tab's kind is unchanged, so a retarget publishes a new tab item
    // without rebuilding this body: the window identity must stay reactive.
    let selected = Pane::new(&state).selected();
    let model = state.model;
    let tile = tab::KIND.register_tile_projection(
        move || selected.get()?.as_git().cloned(),
        move || model.with(|model| model.git.scope.clone()),
    );
    let submit = state
        .connection
        .as_ref()
        .and_then(|connection| connection.feature::<octarium_ui_git::runtime::GitHandle>())
        .map(|git| git.submit_callback())
        .unwrap_or_else(unavailable_submit);
    let toggle = state.clone();
    let navigation = state.clone();
    let workspace_model = state.model;
    let model = state.model;
    let props = GitDockProps {
        model: Prop::bind(move || model.with(|m| m.git.clone())),
        composing: computed(move || model.with(|m| m.files_composing)),
        tile,
        submit,
        active: state.is_active(),
        maximized,
        controls: TileControls {
            open: super::register_git_tile_opener(&state),
            worktree_workspace: Rc::new(move |source, path| {
                workspace_model.with(|model| {
                    let mut rows = model.workspaces.iter().filter(|row| {
                        row.key.backend == source.backend && row.project_id.as_path() == path
                    });
                    let row = rows.next()?;
                    (row.key != *source && rows.next().is_none()).then(|| row.key.clone())
                })
            }),
            open_workspace: Rc::new(move |key| navigation.select_workspace(key)),
            toggle_maximized: Rc::new(move || {
                if !toggle.navigation_blocked() {
                    toggle.activate();
                    toggle.maximized_leaf.update(|current| {
                        *current = if *current == Some(leaf) {
                            None
                        } else {
                            Some(leaf)
                        };
                    });
                }
            }),
        },
        copy,
    };
    // The Dock owns the page registry; a fixture without one still mounts the
    // same page directly.
    match use_context::<octarium_ui_window::DockPages>() {
        Some(pages) => {
            provide_context(props.clone());
            pages.0(GIT_DOCK.id).unwrap_or_else(|| props.mount())
        }
        None => props.mount(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_mounts_only_kinds_with_local_factories() {
        assert!(mount_for("browser").is_some());
        assert!(mount_for("git").is_some());
        assert!(mount_for("unknown").is_none());
    }
}
