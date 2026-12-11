//! The Git tab payload and its presentation.
//!
//! A Git tab is a [`GitTab`] the window carries as an opaque payload. The
//! placement identity is the serialized workspace, built by the kernel; this
//! module only decides what the tab means and how it looks.

use nsh_core::prelude::*;
use octarium_api::WorkspaceKey;
use octarium_ui_theme::style::{self, ColorRole, dimension};
use octarium_ui_window::plugin::TabParts;

use super::tiled::GitTile;
use crate::reader::GitScope;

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

/// One Git tab's appearance, from its identity and the live scope.
pub fn tab_parts(tab: &GitTab, live: Option<&GitScope>) -> TabParts {
    TabParts::new(
        label(tab, live),
        style::icon("git-branch")
            .size(px(dimension::FILE_TREE_ICON))
            .flex_none()
            .text_color(style::color(ColorRole::Accent))
            .into_element(),
    )
}

fn label(tab: &GitTab, live: Option<&GitScope>) -> String {
    if let GitTab::Detail(tile) = tab
        && live == Some(&tile.scope)
        && let Some(target) = &tile.target
    {
        return format!("Git · {}", super::head::short_oid(&target.commit.oid));
    }
    "Git".to_owned()
}
