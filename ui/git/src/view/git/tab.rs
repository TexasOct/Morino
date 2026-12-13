//! The Git tab payload and its presentation.
//!
//! A Git tab is a [`GitTab`] the window carries as an opaque payload. The
//! placement identity is the serialized workspace, built by the kernel; this
//! module only decides what the tab means and how it looks.

use octarium_api::WorkspaceKey;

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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitTabLabel {
    pub title: String,
    pub dirty: bool,
}

pub fn tab_parts(tab: &GitTab, live: Option<&GitScope>) -> GitTabLabel {
    GitTabLabel {
        title: label(tab, live),
        dirty: false,
    }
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
