//! The Git dock tab: a Git window is a registered tab kind, not a leaf-owned
//! overlay. A graph tab belongs to a workspace and uses its current scope.
use std::{any::Any, hash::Hasher, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::{WorkspaceKey, git::GitCommitTarget};
use octarium_domain::workspace::WorkspacePanelPayload;
use octarium_ui_surface::window::{
    resource::ResourceKey,
    tab::{Tab, TabKind},
};
use octarium_ui_theme::style::{self, ColorRole, dimension};
use octarium_ui_window::pane::{PaneItem, PanePayload, hash_payload};

use super::tiled::{GitTile, Open};
use crate::reader::{GitScope, GitView};

pub const KIND: GitKind = GitKind;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GitTab {
    Graph(WorkspaceKey),
    Detail(Box<GitTile>),
}

impl From<GitTile> for GitTab {
    fn from(tile: GitTile) -> Self {
        if tile.target.is_some() {
            Self::Detail(Box::new(tile))
        } else {
            Self::Graph(tile.scope.workspace)
        }
    }
}

impl GitTab {
    fn admit(view: &GitView, scope: GitScope, target: Option<GitCommitTarget>) -> Option<Self> {
        if view.scope.as_ref() != Some(&scope)
            || target
                .as_ref()
                .is_some_and(|target| !view.knows_commit(target))
        {
            return None;
        }
        Some(GitTile { scope, target }.into())
    }

    /// Persist one graph tab per workspace. Commit selections are scope-bound.
    pub fn save(&self, workspace: &WorkspaceKey) -> Option<WorkspacePanelPayload> {
        (self.workspace() == workspace).then_some(WorkspacePanelPayload::Git)
    }

    pub fn restore(workspace: &WorkspaceKey, payload: WorkspacePanelPayload) -> Option<Self> {
        matches!(payload, WorkspacePanelPayload::Git).then(|| Self::Graph(workspace.clone()))
    }

    pub fn workspace(&self) -> &WorkspaceKey {
        match self {
            Self::Graph(workspace) => workspace,
            Self::Detail(tile) => &tile.scope.workspace,
        }
    }

    /// Rebind the graph to the live scope. Commit selections belong to the
    /// scope that observed the commit and fall back to the graph on reconnect.
    pub fn tile(&self, scope: &GitScope) -> Option<GitTile> {
        if self.workspace() != &scope.workspace {
            return None;
        }
        if let Self::Detail(tile) = self
            && &tile.scope == scope
        {
            return Some((**tile).clone());
        }
        Some(GitTile {
            scope: scope.clone(),
            target: None,
        })
    }
}

impl PanePayload for GitTab {
    fn kind(&self) -> &'static str {
        "git"
    }

    fn resource_key(&self) -> ResourceKey {
        ResourceKey::new(
            "git",
            serde_json::to_string(self.workspace()).expect("workspace identity is serializable"),
        )
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn dyn_eq(&self, other: &dyn PanePayload) -> bool {
        other
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|rhs| self == rhs)
    }

    fn dyn_hash(&self, state: &mut dyn Hasher) {
        hash_payload(self, state);
    }
}

pub trait GitPaneItem {
    fn git_tab(tab: GitTab) -> Self;
    fn git(window: GitTile) -> Self;
    fn git_graph(workspace: WorkspaceKey) -> Self;
    fn as_git(&self) -> Option<&GitTab>;
}

impl GitPaneItem for PaneItem {
    fn git_tab(tab: GitTab) -> Self {
        Self::custom(tab)
    }

    fn git(window: GitTile) -> Self {
        Self::git_tab(window.into())
    }

    fn git_graph(workspace: WorkspaceKey) -> Self {
        Self::git_tab(GitTab::Graph(workspace))
    }

    fn as_git(&self) -> Option<&GitTab> {
        self.downcast::<GitTab>()
    }
}

pub struct GitKind;

impl GitKind {
    pub fn register_tile_opener<M: 'static>(
        &self,
        model: ReadSignal<M>,
        view: fn(&M) -> &GitView,
        connected: impl Fn() -> bool + 'static,
        place: impl Fn(GitTab) + 'static,
    ) -> Open {
        Rc::new(move |scope, target| {
            if connected()
                && let Some(tab) =
                    model.with_untracked(|model| GitTab::admit(view(model), scope, target))
            {
                place(tab);
            }
        })
    }

    pub fn register_tile_projection(
        &self,
        selected: impl Fn() -> Option<GitTab> + 'static,
        scope: impl Fn() -> Option<GitScope> + 'static,
    ) -> Memo<Option<GitTile>> {
        computed(move || selected()?.tile(&scope()?))
    }
}

impl TabKind for GitKind {
    fn id(&self) -> &'static str {
        "git"
    }

    fn tab<'a>(
        &self,
        identity: &'a dyn Any,
        host: Option<Box<dyn Any>>,
    ) -> Option<Box<dyn Tab + 'a>> {
        let tab = identity.downcast_ref::<GitTab>()?;
        let live = host.and_then(|host| host.downcast::<GitScope>().ok());
        Some(Box::new(GitTabLabel { tab, live }))
    }

    /// A Git tab owns no backend job; closing settles immediately.
    fn requires_backend(&self) -> bool {
        false
    }

    fn merge_key(&self, identity: &dyn Any) -> Option<String> {
        let tab = identity.downcast_ref::<GitTab>()?;
        Some(serde_json::to_string(tab.workspace()).expect("workspace identity is serializable"))
    }
}

struct GitTabLabel<'a> {
    tab: &'a GitTab,
    live: Option<Box<GitScope>>,
}

impl GitTabLabel<'_> {
    fn label(&self) -> String {
        if let GitTab::Detail(tile) = self.tab
            && self.live.as_deref() == Some(&tile.scope)
            && let Some(target) = &tile.target
        {
            return format!("Git · {}", super::head::short_oid(&target.commit.oid));
        }
        "Git".to_owned()
    }
}

impl Tab for GitTabLabel<'_> {
    fn title(&self) -> String {
        self.label()
    }

    fn close_title(&self) -> String {
        self.label()
    }

    fn accessibility(&self) -> String {
        self.label()
    }

    fn dirty(&self) -> bool {
        false
    }

    fn decoration(&self) -> AnyElement {
        style::icon("git-branch")
            .size(px(dimension::FILE_TREE_ICON))
            .flex_none()
            .text_color(style::color(ColorRole::Accent))
            .into_element()
    }
}
