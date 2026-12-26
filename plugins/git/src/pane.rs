//! Feature-owned Git panel view state, keyed by workspace.
//!
//! A workspace's Git panel survives tab switches, inline panel unmounts and
//! layout restores. The plugin owns that state so returning to the workspace
//! paints the same view, selected commit, worktree file, topology branch and
//! graph filter instead of rebuilding fresh local signals.
//!
//! Selections name the thing they select: a history file keeps the complete
//! commit target and comparison base, a worktree file keeps the repository,
//! raw path, comparison side and the observed status revision. Labels and row
//! indexes are never identities.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeSet, HashMap},
    rc::Rc,
};

use morino_api::{
    WorkspaceKey,
    git::{GitCommitFile, GitCommitTarget, GitGraphFilter, GitPath, GitRepository},
};
use nsh_core::{
    element::{EngineId, engine_id},
    prelude::{Owner, Signal, signal, untracked},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitPaneView {
    #[default]
    Graph,
    Worktree,
    Topology,
}

/// Which side of the worktree state a diff reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GitChangeSide {
    /// Index to working tree.
    #[default]
    Unstaged,
    /// HEAD to index.
    Staged,
    /// Empty content to the current working-tree file.
    Untracked,
}

impl GitChangeSide {
    pub fn is_worktree(self) -> bool {
        matches!(self, Self::Unstaged | Self::Untracked)
    }
}

/// One file inside an immutable commit comparison.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHistoryFile {
    pub target: GitCommitTarget,
    pub file: GitCommitFile,
}

/// One file inside the current worktree observation. `revision` is the
/// controller revision the path was listed under; a later observation that
/// cannot confirm the path makes the selection stale instead of relabelling it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitWorktreeFile {
    pub workspace: WorkspaceKey,
    pub repository: GitRepository,
    pub path: GitPath,
    pub side: GitChangeSide,
    pub status_version: u64,
}

/// Independent selections kept per view so switching views restores the
/// previous object instead of clearing it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitFileSelection {
    pub history: Option<GitHistoryFile>,
    pub worktree: Option<GitWorktreeFile>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GitPaneState {
    pub view: GitPaneView,
    /// Commit selected in the log / opened from a drawer or topology.
    pub selected: Option<GitCommitTarget>,
    pub topology_branch: Option<String>,
    pub graph_filter: GitGraphFilter,
    pub topology_rail_ratio: Option<f32>,
    pub files: GitFileSelection,
    /// Commit previews and workspace comparisons have independent visibility.
    pub preview_open: bool,
    pub worktree_closed: bool,
    /// The diff preview fills the log column until restored.
    pub preview_maximized: bool,
    /// Diff preferences survive view switches and remounts.
    pub diff_split: bool,
    pub diff_wrap: bool,
    pub ignore_whitespace: bool,
    pub diff_height: Option<f32>,
    /// Folded file-tree keys, keyed by complete repository-relative path.
    pub folded_paths: BTreeSet<String>,
    /// The branch rail is shown on wide panes unless the user collapsed it.
    pub branch_rail_collapsed: bool,
    /// On narrow panes the inspector enters from the log; selecting a commit
    /// opens it and going back closes it.
    pub inspector_open: bool,
    /// The wide/medium inspector column can be collapsed by the reader.
    pub inspector_collapsed: bool,
    pub branch_rail_width: Option<f32>,
    pub inspector_width: Option<f32>,
    pub details_height: Option<f32>,
}

#[derive(Clone)]
pub struct GitPaneStore {
    data: Rc<RefCell<HashMap<WorkspaceKey, GitPaneState>>>,
    rev: Rc<Cell<u64>>,
    version: Signal<u64>,
    engine: Option<EngineId>,
}

impl GitPaneStore {
    pub fn new(owner: &Owner) -> Self {
        owner.run(|| Self {
            data: Rc::new(RefCell::new(HashMap::new())),
            rev: Rc::new(Cell::new(0)),
            version: signal(0),
            engine: engine_id(),
        })
    }

    fn in_reactive_runtime(&self) -> bool {
        self.engine.is_some() && engine_id() == self.engine
    }

    /// Read one workspace's pane state. Tracks the signal in a reactive read.
    pub fn state(&self, workspace: &WorkspaceKey) -> GitPaneState {
        if self.in_reactive_runtime() {
            let _ = self.version.get();
        }
        self.data
            .borrow()
            .get(workspace)
            .cloned()
            .unwrap_or_default()
    }

    /// Subscribes to any pane-state update across all workspaces.
    pub(crate) fn track(&self) {
        if self.in_reactive_runtime() {
            let _ = self.version.get();
        }
    }

    /// Flushes pane mutations made outside the reactive runtime into `version`.
    pub(crate) fn sync_reactive(&self) {
        if !self.in_reactive_runtime() {
            return;
        }
        let current = self.rev.get();
        if self.version.get_untracked() != current {
            untracked(|| self.version.set(current));
        }
    }

    pub fn update(&self, workspace: &WorkspaceKey, update: impl FnOnce(&mut GitPaneState)) {
        let next_rev = {
            let mut panes = self.data.borrow_mut();
            let current = panes.get(workspace).cloned().unwrap_or_default();
            let mut next = current.clone();
            update(&mut next);
            if next == current {
                None
            } else {
                panes.insert(workspace.clone(), next);
                let next_rev = self.rev.get().wrapping_add(1);
                self.rev.set(next_rev);
                Some(next_rev)
            }
        };
        if let Some(next_rev) = next_rev
            && self.in_reactive_runtime()
        {
            untracked(|| self.version.set(next_rev));
        }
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

    /// Select a commit without leaving the log. A different commit leaves the
    /// previous file selection in place as an identity hint: it no longer
    /// matches `target`, so its diff is immediately invalid, and the UI re-picks
    /// the same path or the first valid file once the new changes arrive.
    pub fn select_commit(&self, target: GitCommitTarget) {
        self.update(|pane| {
            if pane.selected.as_ref() != Some(&target) {
                pane.selected = Some(target);
            }
        });
    }

    /// Open one immutable file inside the selected commit comparison.
    pub fn open_history_file(&self, target: GitCommitTarget, file: GitCommitFile) {
        self.update(|pane| {
            pane.view = GitPaneView::Graph;
            pane.selected = Some(target.clone());
            pane.files.history = Some(GitHistoryFile { target, file });
            pane.preview_open = true;
        });
    }

    /// Select a file in the current workspace view.
    pub fn select_worktree_file(&self, file: GitWorktreeFile) {
        self.update(|pane| {
            pane.files.worktree = Some(file);
            pane.worktree_closed = false;
        });
    }

    /// Drop a history file selection that no longer belongs to `target`.
    pub fn retain_history_file_for(&self, target: &GitCommitTarget) {
        self.update(|pane| {
            if pane
                .files
                .history
                .as_ref()
                .is_some_and(|history| &history.target != target)
            {
                pane.files.history = None;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use morino_api::{BackendId, WorkspaceKey};
    use morino_domain::workspace::WorkspaceId;
    use nsh_core::{
        element::{Runtime, create_root},
        prelude::{Owner, effect},
    };

    use super::{GitPaneStore, GitPaneView};

    #[test]
    fn noop_update_does_not_notify_subscribers() {
        let runtime = Runtime::default();
        let _entered = runtime.enter();
        let runs = Rc::new(Cell::new(0usize));
        let ws = WorkspaceKey {
            backend: BackendId::parse("local").expect("backend id"),
            workspace: WorkspaceId::new(),
        };
        let (owner, store) = create_root(|| {
            let store = GitPaneStore::new(&Owner::current());
            let effect_store = store.clone();
            let effect_ws = ws.clone();
            let effect_runs = Rc::clone(&runs);
            effect(move || {
                let _ = effect_store.state(&effect_ws);
                effect_runs.set(effect_runs.get() + 1);
            });
            store
        });
        assert_eq!(runs.get(), 1);

        // No-op writes (including leaving a missing entry at default) must not re-run effects.
        store.update(&ws, |pane| {
            if pane.diff_wrap {
                pane.diff_wrap = true;
            }
        });
        assert_eq!(runs.get(), 1);

        // Real change notifies once.
        store.update(&ws, |pane| pane.view = GitPaneView::Worktree);
        assert_eq!(runs.get(), 2);

        // Repeated identical write must not re-run effects again.
        store.update(&ws, |pane| pane.view = GitPaneView::Worktree);
        assert_eq!(runs.get(), 2);
        owner.dispose();
    }
}
