//! The registered Dock page for a Git window. The Dock mounts it through the
//! surface registry; the page owns only its own body and reads its window
//! identity from the props the dock card provides.
use std::{path::Path, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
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

/// Narrow host port through which a Git Dock body and tile opener reach workspace navigation and tabs.
pub trait GitDockHost: Clone + 'static {
    fn git_model(&self) -> Prop<GitView>;
    fn git_composing(&self) -> Memo<bool>;
    fn git_submit(&self) -> Submit;
    fn git_active(&self) -> Memo<bool>;
    fn git_maximized(&self, leaf: LeafId) -> bool;
    fn git_toggle_maximized(&self, leaf: LeafId);
    fn git_worktree_workspace(&self, source: &WorkspaceKey, path: &Path) -> Option<WorkspaceKey>;
    fn git_open_workspace(&self, key: WorkspaceKey);
    fn git_open_tab(&self, item: PaneItem);
    fn git_selected_tab(&self) -> Memo<Option<PaneItem>>;
    fn git_leaf_id(&self) -> LeafId;
    fn git_connected(&self) -> bool;
}

/// Admit and open Git commit or graph tabs from observed workspace facts.
pub fn tile_opener<H: GitDockHost>(host: &H) -> Open {
    let model = host.git_model();
    let place = host.clone();
    let connected = host.git_connected();
    Rc::new(move |scope, target| {
        if connected
            && let Some(tab) = model.with_untracked(|view| GitTab::admit(view, scope, target))
        {
            place.git_open_tab(PaneItem::git_tab(tab));
        }
    })
}

/// Build the Git Dock window body for `item`, mounting its registered Dock page.
pub fn mount<H: GitDockHost>(
    host: H,
    item: PaneItem,
    copy: GitCopy,
    _interactive: Memo<bool>,
) -> AnyElement {
    if item.as_git().is_none() {
        return view().into_element();
    }
    let leaf = host.git_leaf_id();
    let maximized_host = host.clone();
    let maximized = computed(move || maximized_host.git_maximized(leaf));
    // The Dock mounts one body per kind and keeps it mounted while the
    // selected tab's kind is unchanged, so a retarget publishes a new tab item
    // without rebuilding this body: the window identity must stay reactive.
    let selected = host.git_selected_tab();
    let model = host.git_model();
    let scope_model = model.clone();
    let tile = tab::register_tile_projection(
        move || selected.get()?.as_git().cloned(),
        move || scope_model.with(|view| view.scope.clone()),
    );
    let submit = host.git_submit();
    let worktree_host = host.clone();
    let workspace_host = host.clone();
    let toggle_host = host.clone();
    let open = tile_opener(&host);
    let props = GitDockProps {
        model,
        composing: host.git_composing(),
        tile,
        submit,
        active: host.git_active(),
        maximized,
        controls: TileControls {
            open,
            worktree_workspace: Rc::new(move |source, path| {
                worktree_host.git_worktree_workspace(source, path)
            }),
            open_workspace: Rc::new(move |key| workspace_host.git_open_workspace(key)),
            toggle_maximized: Rc::new(move || toggle_host.git_toggle_maximized(leaf)),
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
