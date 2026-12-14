//! Feature-owned Git panel view state, keyed by workspace.
//!
//! A workspace's Git tab survives tab switches, inline panel unmounts and
//! layout restores. The plugin owns that state so returning to the workspace
//! paints the same view, selected commit, topology branch and graph filter
//! instead of rebuilding fresh local signals.

use std::collections::HashMap;

use nsh_core::prelude::{Owner, Signal, signal};
use octarium_api::{
    WorkspaceKey,
    git::{GitCommitTarget, GitGraphFilter},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitPaneView {
    #[default]
    Graph,
    Detail,
    Topology,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GitPaneState {
    pub view: GitPaneView,
    pub selected: Option<GitCommitTarget>,
    pub topology_branch: Option<String>,
    pub graph_filter: GitGraphFilter,
    pub topology_rail_ratio: Option<f32>,
}

#[derive(Clone)]
pub struct GitPaneStore {
    panes: Signal<HashMap<WorkspaceKey, GitPaneState>>,
}

impl GitPaneStore {
    pub fn new(owner: &Owner) -> Self {
        owner.run(|| Self {
            panes: signal(HashMap::new()),
        })
    }

    /// Read one workspace's pane state. Tracks the signal in a reactive read.
    pub fn state(&self, workspace: &WorkspaceKey) -> GitPaneState {
        self.panes
            .with(|panes| panes.get(workspace).cloned().unwrap_or_default())
    }

    pub fn update(&self, workspace: &WorkspaceKey, update: impl FnOnce(&mut GitPaneState)) {
        self.panes.update(|panes| {
            let entry = panes.entry(workspace.clone()).or_default();
            update(entry);
        });
    }
}

/// Binds the shared store to one workspace.
#[derive(Clone)]
pub struct GitPaneBinding {
    workspace: WorkspaceKey,
    store: GitPaneStore,
}

impl GitPaneBinding {
    pub fn new(workspace: WorkspaceKey, store: GitPaneStore) -> Self {
        Self { workspace, store }
    }

    pub fn workspace(&self) -> &WorkspaceKey {
        &self.workspace
    }

    pub fn state(&self) -> GitPaneState {
        self.store.state(&self.workspace)
    }

    pub fn update(&self, update: impl FnOnce(&mut GitPaneState)) {
        self.store.update(&self.workspace, update);
    }

    pub fn view(&self) -> GitPaneView {
        self.state().view
    }

    pub fn select(&self, target: GitCommitTarget, detail: bool) {
        self.update(|pane| {
            pane.selected = Some(target);
            if detail {
                pane.view = GitPaneView::Detail;
            }
        });
    }
}
