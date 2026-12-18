//! The plugin-owned Git projection.
//!
//! One signal per frame, created under the frame's owner, replaces the old
//! window store slot. A backend publication writes into it and every reader
//! subscribes through the same reactive graph.

use std::collections::HashMap;

use nsh_core::prelude::{Owner, Signal, signal};
use octarium_api::{ServiceId, WorkspaceKey};
use octarium_ui_surface::plugin::ResourceKey;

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
    store: Signal<GitStore>,
    /// Per-workspace panel view state; not cleared with the live scope.
    pub panes: GitPaneStore,
    /// The last same-workspace pane a drawer entry opened Git from. Kept in
    /// memory only so closing Git can return focus; layout never stores it.
    sources: Signal<HashMap<WorkspaceKey, ResourceKey>>,
}

impl GitState {
    pub fn new(owner: &Owner) -> Self {
        owner.run(|| Self {
            store: signal(GitStore::default()),
            panes: GitPaneStore::new(owner),
            sources: signal(HashMap::new()),
        })
    }

    /// The current view, tracked for a renderer that reads it.
    pub fn view(&self) -> GitView {
        self.store.with(|store| store.view.clone())
    }

    /// One summary per workspace, tracked for a renderer that reads it.
    pub fn summaries(&self) -> HashMap<WorkspaceKey, WorkspaceGitSummary> {
        self.store.with(|store| store.summaries.clone())
    }

    /// Summary for one workspace: live repository overview when currently
    /// observing that workspace, falling back to its cached summary.
    pub fn summary_for(&self, workspace: &WorkspaceKey) -> Option<WorkspaceGitSummary> {
        self.store.with(|store| {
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
        })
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
        self.store.with(|store| {
            store
                .view
                .observed_summary(
                    connected,
                    request,
                    registry_request,
                    selected,
                    registry_service,
                )
                .map(|(key, summary)| (key.clone(), summary))
        })
    }

    /// The workspace scope the current view observed.
    pub(crate) fn scope(&self) -> Option<GitScope> {
        self.store.with(|store| store.view.scope.clone())
    }

    pub fn apply_snapshot(&self, publication: GitPublication) {
        self.store.update(|store| store.apply_snapshot(publication));
    }

    /// A state outside a window owner, for client tests that only read it.
    #[cfg(feature = "test-support")]
    pub fn detached_for_test() -> Self {
        Self::new(&Owner::detached())
    }

    /// Set the observed scope for a client test.
    #[cfg(feature = "test-support")]
    pub fn set_scope_for_test(&self, scope: Option<GitScope>) {
        self.store.update(|store| store.view.scope = scope);
    }

    /// Seed one workspace summary for a client test.
    #[cfg(feature = "test-support")]
    pub fn seed_summary_for_test(
        &self,
        workspace: octarium_api::WorkspaceKey,
        summary: crate::reader::WorkspaceGitSummary,
    ) {
        self.store.update(|store| {
            store.summaries.insert(workspace, summary);
        });
    }

    pub fn apply_frame(&self, publication: GitPublication, accept_view: bool) {
        self.store
            .update(|store| store.apply_frame(publication, accept_view));
    }

    pub fn clear_view(&self) {
        self.store.update(|store| store.view = GitView::default());
    }

    /// Remember the pane that opened Git from a drawer for this workspace.
    pub fn remember_source(&self, workspace: WorkspaceKey, resource: ResourceKey) {
        self.sources.update(|sources| {
            sources.insert(workspace, resource);
        });
    }

    pub fn source_for(&self, workspace: &WorkspaceKey) -> Option<ResourceKey> {
        self.sources.with(|sources| sources.get(workspace).cloned())
    }
}

fn to_vcs_summary(
    summary: WorkspaceGitSummary,
) -> octarium_ui_surface::plugin::WorkspaceVcsSummary {
    octarium_ui_surface::plugin::WorkspaceVcsSummary {
        branch: summary.branch,
        worktree: summary.worktree,
        linked_worktree: summary.linked_worktree,
    }
}

impl octarium_ui_surface::plugin::WorkspaceVcsProvider for GitState {
    fn summaries(&self) -> HashMap<WorkspaceKey, octarium_ui_surface::plugin::WorkspaceVcsSummary> {
        GitState::summaries(self)
            .into_iter()
            .map(|(key, summary)| (key, to_vcs_summary(summary)))
            .collect()
    }

    fn summary_for(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<octarium_ui_surface::plugin::WorkspaceVcsSummary> {
        GitState::summary_for(self, workspace).map(to_vcs_summary)
    }

    fn observed_summary(
        &self,
        connected: bool,
        request: u64,
        registry_request: Option<u64>,
        selected: Option<&WorkspaceKey>,
        registry_service: Option<&ServiceId>,
    ) -> Option<(
        WorkspaceKey,
        octarium_ui_surface::plugin::WorkspaceVcsSummary,
    )> {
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
