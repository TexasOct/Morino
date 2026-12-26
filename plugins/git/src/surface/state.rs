//! The plugin-owned Git projection.
//!
//! One signal per frame, created under the frame's owner, replaces the old
//! window store slot. A backend publication writes into it and every reader
//! subscribes through the same reactive graph.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
};

use morino_api::{ServiceId, WorkspaceKey};
use morino_ui_surface::plugin::{ResourceKey, WorkspaceVcsProvider, WorkspaceVcsSummary};
use nsh_core::{
    element::{EngineId, engine_id},
    prelude::{Owner, Signal, signal, untracked},
};

use crate::{
    pane::GitPaneStore,
    plugin::GitPublication,
    reader::{GitScope, GitView, WorkspaceGitSummary},
};

/// The Git model one window owns.
#[derive(Clone, Default, PartialEq)]
pub struct GitStore {
    pub view: GitView,
    /// One summary per workspace, published with every frame.
    pub summaries: HashMap<WorkspaceKey, WorkspaceGitSummary>,
}

impl GitStore {
    pub fn apply_snapshot(&mut self, publication: GitPublication) {
        self.view = publication.view;
        self.summaries = publication.summaries;
    }

    /// A frame publication may be stale for the view, but it always carries the
    /// current per-workspace summaries.
    pub fn apply_frame(&mut self, publication: GitPublication, accept_view: bool) {
        if accept_view {
            self.view = publication.view;
        }
        self.summaries = publication.summaries;
    }
}

#[derive(Clone)]
pub struct GitState {
    data: Rc<RefCell<GitStore>>,
    store_rev: Rc<Cell<u64>>,
    store_version: Signal<u64>,
    /// Per-workspace panel view state; not cleared with the live scope.
    pub panes: GitPaneStore,
    /// The last same-workspace pane a drawer entry opened Git from. Kept in
    /// memory only so closing Git can return focus; layout never stores it.
    sources_data: Rc<RefCell<HashMap<WorkspaceKey, ResourceKey>>>,
    sources_rev: Rc<Cell<u64>>,
    sources_version: Signal<u64>,
    engine: Option<EngineId>,
}

impl GitState {
    pub fn new(owner: &Owner) -> Self {
        owner.run(|| Self {
            data: Rc::new(RefCell::new(GitStore::default())),
            store_rev: Rc::new(Cell::new(0)),
            store_version: signal(0),
            panes: GitPaneStore::new(owner),
            sources_data: Rc::new(RefCell::new(HashMap::new())),
            sources_rev: Rc::new(Cell::new(0)),
            sources_version: signal(0),
            engine: engine_id(),
        })
    }

    fn in_reactive_runtime(&self) -> bool {
        self.engine.is_some() && engine_id() == self.engine
    }

    fn track_store(&self) {
        if self.in_reactive_runtime() {
            let _ = self.store_version.get();
        }
    }

    fn track_sources(&self) {
        if self.in_reactive_runtime() {
            let _ = self.sources_version.get();
        }
    }

    fn bump_store(&self, immediate_notify: bool) {
        let next = self.store_rev.get().wrapping_add(1);
        self.store_rev.set(next);
        if self.in_reactive_runtime() {
            if immediate_notify {
                self.store_version.set(next);
            } else {
                untracked(|| self.store_version.set(next));
            }
        }
    }

    fn bump_sources(&self) {
        let next = self.sources_rev.get().wrapping_add(1);
        self.sources_rev.set(next);
        if self.in_reactive_runtime() {
            untracked(|| self.sources_version.set(next));
        }
    }

    /// Flushes mutations made outside the reactive runtime into version signals.
    pub(crate) fn sync_reactive(&self) {
        if self.in_reactive_runtime() {
            let store_rev = self.store_rev.get();
            if self.store_version.get_untracked() != store_rev {
                untracked(|| self.store_version.set(store_rev));
            }
            let sources_rev = self.sources_rev.get();
            if self.sources_version.get_untracked() != sources_rev {
                untracked(|| self.sources_version.set(sources_rev));
            }
        }
        self.panes.sync_reactive();
    }

    /// The current view, tracked for a renderer that reads it.
    pub fn view(&self) -> GitView {
        self.track_store();
        self.data.borrow().view.clone()
    }

    /// Reads both `store` and `panes` so reactive subscribers re-run on any change.
    pub(crate) fn track_all(&self) {
        self.track_store();
        self.panes.track();
    }

    /// One summary per workspace, tracked for a renderer that reads it.
    pub fn summaries(&self) -> HashMap<WorkspaceKey, WorkspaceGitSummary> {
        self.track_store();
        self.data.borrow().summaries.clone()
    }

    /// Summary for one workspace: live repository overview when currently
    /// observing that workspace, falling back to its cached summary.
    pub fn summary_for(&self, workspace: &WorkspaceKey) -> Option<WorkspaceGitSummary> {
        self.track_store();
        let store = self.data.borrow();
        let view = &store.view;
        let live = (matches!(view.presence, crate::reader::GitPresence::Repository)
            && view
                .scope
                .as_ref()
                .is_some_and(|scope| &scope.workspace == workspace))
        .then(|| {
            view.overview.as_ref().and_then(|overview| {
                let repository = overview.repository()?;
                let status = overview.status()?;
                Some(WorkspaceGitSummary {
                    branch: status.head.branch.clone(),
                    worktree: repository.worktree_root.clone(),
                    linked_worktree: repository.git_directory != repository.common_directory,
                })
            })
        })
        .flatten();
        live.or_else(|| store.summaries.get(workspace).cloned())
    }

    /// The live summary of the selected workspace, when this view observed it.
    pub fn observed_summary(
        &self,
        connected: bool,
        request: u64,
        registry_request: Option<u64>,
        selected: Option<&WorkspaceKey>,
        registry_service: Option<&ServiceId>,
    ) -> Option<(WorkspaceKey, WorkspaceGitSummary)> {
        self.track_store();
        self.data
            .borrow()
            .view
            .observed_summary(
                connected,
                request,
                registry_request,
                selected,
                registry_service,
            )
            .map(|(key, summary)| (key.clone(), summary))
    }

    /// The workspace scope the current view observed.
    pub(crate) fn scope(&self) -> Option<GitScope> {
        self.track_store();
        self.data.borrow().view.scope.clone()
    }

    pub fn apply_snapshot(&self, publication: GitPublication) {
        self.data.borrow_mut().apply_snapshot(publication);
        self.bump_store(true);
    }

    /// A state outside a window owner, for client tests that only read it.
    #[cfg(feature = "test-support")]
    pub fn detached_for_test() -> Self {
        Self::new(&Owner::detached())
    }

    /// Set the observed scope for a client test.
    #[cfg(feature = "test-support")]
    pub fn set_scope_for_test(&self, scope: Option<GitScope>) {
        self.data.borrow_mut().view.scope = scope;
        self.bump_store(false);
    }

    /// Seed one workspace summary for a client test.
    #[cfg(feature = "test-support")]
    pub fn seed_summary_for_test(&self, workspace: WorkspaceKey, summary: WorkspaceGitSummary) {
        self.data
            .borrow_mut()
            .summaries
            .insert(workspace, summary);
        self.bump_store(false);
    }

    pub fn apply_frame(&self, publication: GitPublication, accept_view: bool) {
        self.data
            .borrow_mut()
            .apply_frame(publication, accept_view);
        self.bump_store(true);
    }

    pub fn clear_view(&self) {
        self.data.borrow_mut().view = GitView::default();
        self.bump_store(true);
    }

    /// Remember the pane that opened Git from a drawer for this workspace.
    pub fn remember_source(&self, workspace: WorkspaceKey, resource: ResourceKey) {
        self.sources_data
            .borrow_mut()
            .insert(workspace, resource);
        self.bump_sources();
    }

    pub fn source_for(&self, workspace: &WorkspaceKey) -> Option<ResourceKey> {
        self.track_sources();
        self.sources_data.borrow().get(workspace).cloned()
    }
}

fn to_vcs_summary(summary: WorkspaceGitSummary) -> WorkspaceVcsSummary {
    WorkspaceVcsSummary {
        branch: summary.branch,
        worktree: summary.worktree,
        linked_worktree: summary.linked_worktree,
    }
}

impl WorkspaceVcsProvider for GitState {
    fn summaries(&self) -> HashMap<WorkspaceKey, WorkspaceVcsSummary> {
        GitState::summaries(self)
            .into_iter()
            .map(|(key, summary)| (key, to_vcs_summary(summary)))
            .collect()
    }

    fn summary_for(&self, workspace: &WorkspaceKey) -> Option<WorkspaceVcsSummary> {
        GitState::summary_for(self, workspace).map(to_vcs_summary)
    }

    fn observed_summary(
        &self,
        connected: bool,
        request: u64,
        registry_request: Option<u64>,
        selected: Option<&WorkspaceKey>,
        registry_service: Option<&ServiceId>,
    ) -> Option<(WorkspaceKey, WorkspaceVcsSummary)> {
        GitState::observed_summary(
            self,
            connected,
            request,
            registry_request,
            selected,
            registry_service,
        )
        .map(|(key, summary)| (key, to_vcs_summary(summary)))
    }
}
