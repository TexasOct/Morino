//! The Git tab capability and its Dock page.
//!
//! A Git tab is a [`GitTab`] payload with the serialized workspace as its
//! placement key. Presentation reuses the legacy tab parts, the body reuses the
//! legacy Dock props now built from plugin state, and persistence writes the
//! workspace so a restored tab reopens its graph.

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_ui_window::{
    Surface,
    plugin::{
        Body, BodyCx, PageContribution, RestoreCx, SaveCx, SavedTab, TabClose, TabCx, TabDrag,
        TabItem, TabKey, TabKind, TabParts, TabPersistence,
    },
};

use super::{GitServices, GitState, KIND, TAB_SCHEMA};
use crate::view::git::{
    GIT_DOCK, GitCopy, GitDockProps,
    tab::{self, GitTab},
    tiled::{GitTile, Open, TileControls},
};

/// One Git tab: the feature's payload plus the workspace placement key.
pub fn item(tab: GitTab) -> TabItem {
    let key = serde_json::to_string(tab.workspace()).expect("workspace identity is serializable");
    TabItem::new(TabKey::new(KIND, key), tab)
}

/// The `TabKind` + `TabPersistence` half of the Git plugin.
pub struct GitTabs {
    state: Rc<GitState>,
    services: GitServices,
}

impl GitTabs {
    pub(crate) fn new(state: Rc<GitState>, services: GitServices) -> Self {
        Self { state, services }
    }
}

/// The tile opener shared by the Dock page and the drawer.
pub fn opener(state: Rc<GitState>, services: GitServices) -> Open {
    let connected = (services.connected)();
    let open = services.open_tab.clone();
    Rc::new(move |scope, target| {
        if !connected {
            return;
        }
        let view = state.view();
        if view.scope.as_ref() != Some(&scope) {
            return;
        }
        if target
            .as_ref()
            .is_some_and(|target| !view.knows_commit(target))
        {
            return;
        }
        open(GitTile { scope, target }.into());
    })
}

impl TabKind for GitTabs {
    fn id(&self) -> octarium_ui_plugin_wire::KindId {
        KIND
    }

    fn presentation(&self, _cx: &TabCx<'_>, item: &TabItem) -> Option<TabParts> {
        let tab = item.payload::<GitTab>()?;
        let live = self.state.scope();
        Some(tab::tab_parts(tab, live.as_ref()))
    }

    fn body(&self) -> Body {
        let state = self.state.clone();
        let services = self.services.clone();
        Body::Native(Box::new(move |cx| {
            body(state.clone(), services.clone(), cx)
        }))
    }
}

impl TabClose for GitTabs {
    /// A Git window owns no backend job; closing it settles at once.
    fn requires_backend(&self) -> bool {
        false
    }
}

impl TabDrag for GitTabs {}

impl TabPersistence for GitTabs {
    fn save(&self, _cx: &SaveCx<'_>, item: &TabItem) -> Option<SavedTab> {
        let tab = item.payload::<GitTab>()?;
        let payload = serde_json::to_value(tab.workspace()).ok()?;
        Some(SavedTab::new(KIND, TAB_SCHEMA, payload))
    }

    fn restore(&self, cx: &RestoreCx<'_>, saved: SavedTab) -> Option<TabItem> {
        if saved.kind != KIND {
            return None;
        }
        let workspace: WorkspaceKey = serde_json::from_value(saved.payload).ok()?;
        if &workspace != cx.workspace {
            return None;
        }
        Some(item(GitTab::Graph(workspace)))
    }
}

/// The Dock page contribution for a Git window.
pub(super) fn page(state: Rc<GitState>, services: GitServices) -> PageContribution {
    PageContribution::new(Surface::Dock, GIT_DOCK, move || {
        dock_props(
            state.clone(),
            services.clone(),
            services.copy.clone(),
            computed(|| None),
            (services.active)(),
            (services.maximized)(),
            (services.composing)(),
        )
        .mount()
    })
}

fn body(state: Rc<GitState>, services: GitServices, cx: &BodyCx<'_>) -> AnyElement {
    let item = cx.item.clone();
    let tile_state = state.clone();
    let tile = computed(move || {
        let tab = item.payload::<GitTab>()?;
        let scope = tile_state.scope()?;
        tab.tile(&scope)
    });
    dock_props(
        state,
        services.clone(),
        cx.copy,
        tile,
        (services.active)(),
        (services.maximized)(),
        (services.composing)(),
    )
    .mount()
}

#[allow(clippy::too_many_arguments)]
fn dock_props(
    state: Rc<GitState>,
    services: GitServices,
    copy: GitCopy,
    tile: Memo<Option<GitTile>>,
    active: Memo<bool>,
    maximized: Memo<bool>,
    composing: Memo<bool>,
) -> GitDockProps {
    let model_state = state.clone();
    let model = Prop::bind(move || model_state.view());
    let submit = services.submit.clone();

    let open = opener(state.clone(), services.clone());

    let open_worktree = services.open_worktree.clone();
    let toggle = services.toggle_maximized.clone();
    GitDockProps {
        model,
        composing,
        tile,
        submit,
        active,
        maximized,
        controls: TileControls {
            open,
            open_worktree: Rc::new(move |path| open_worktree(path)),
            toggle_maximized: toggle,
        },
        copy,
    }
}
