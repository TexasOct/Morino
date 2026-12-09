//! The registered Dock page for a Git window. The Dock mounts it through the
//! surface registry; the page owns only its own body and reads its window
//! identity from the props the dock card provides.
use std::{path::Path, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_window::{
    DockPages, Page, PageDescriptor, PageId, dock::tiling::LeafId, pane::PaneItem,
};

use super::{
    GitCopy, Submit,
    tab::{self, GitPaneItem, GitTab},
    tiled::{self, GitTile, Open, TileControls},
};
use crate::reader::GitView;
use crate::window::GitWindow;

/// Admit and open Git commit or graph tabs from observed workspace facts.
pub fn tile_opener(window: &GitWindow) -> Open {
    let model = window.model;
    let place = window.clone();
    let connected = window.connected;
    Rc::new(move |scope, target| {
        if connected
            && let Some(tab) = model.with_untracked(|view| GitTab::admit(view, scope, target))
        {
            place.open_tab(PaneItem::git_tab(tab));
        }
    })
}

/// Build the Git Dock window body for `item`, mounting its registered Dock page.
pub fn mount(
    window: GitWindow,
    item: PaneItem,
    copy: GitCopy,
    _interactive: Memo<bool>,
) -> AnyElement {
    if item.as_git().is_none() {
        return view().into_element();
    }
    let leaf = window.leaf;
    let maximized = window.maximized;
    // The Dock mounts one body per kind and keeps it mounted while the
    // selected tab's kind is unchanged, so a retarget publishes a new tab item
    // without rebuilding this body: the window identity must stay reactive.
    let selected = window.selected;
    let composing = window.composing;
    let active = window.active;
    let model = window.model;
    let scope_model = model;
    let tile = tab::register_tile_projection(
        move || selected.get()?.as_git().cloned(),
        move || scope_model.with(|view| view.scope.clone()),
    );
    let submit = window.submit.clone();
    let open = tile_opener(&window);
    let worktree_window = window.clone();
    let toggle_window = window.clone();
    let props = GitDockProps {
        model,
        composing,
        tile,
        submit,
        active,
        maximized,
        controls: TileControls {
            open,
            open_worktree: Rc::new(move |path| worktree_window.open_worktree(path.to_path_buf())),
            toggle_maximized: Rc::new(move || toggle_window.toggle_maximized()),
        },
        copy,
    };
    // The Dock owns the page registry; a fixture without one still mounts the
    // same page directly.
    match use_context::<DockPages>() {
        Some(pages) => {
            provide_context(props.clone());
            pages.0(GIT_DOCK.id).unwrap_or_else(|| props.mount())
        }
        None => props.mount(),
    }
}

pub const GIT_DOCK: PageDescriptor = PageDescriptor {
    id: PageId("octarium.git/window"),
    title: MessageId::ShellInspectorGit,
    icon: "git-branch",
};

/// Everything a Git window needs from the leaf that hosts it.
#[derive(Clone)]
pub struct GitDockProps {
    pub model: Prop<GitView>,
    pub composing: Memo<bool>,
    pub tile: Memo<Option<GitTile>>,
    pub submit: Submit,
    pub active: Memo<bool>,
    pub maximized: Memo<bool>,
    pub controls: TileControls,
    pub copy: GitCopy,
}

pub struct GitDockPage {
    pub props: GitDockProps,
}

impl GitDockPage {
    /// Build the page under the dock card's provided props.
    pub fn from_context() -> Self {
        Self {
            props: use_context::<GitDockProps>().expect("the dock card provides Git window props"),
        }
    }
}

impl Page for GitDockPage {
    const DESCRIPTOR: PageDescriptor = GIT_DOCK;

    fn mount(self) -> AnyElement {
        self.props.mount()
    }
}

impl GitDockProps {
    pub fn mount(self) -> AnyElement {
        tiled::pane(self).into_element()
    }
}
