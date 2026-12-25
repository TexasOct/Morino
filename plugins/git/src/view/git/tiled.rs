//! Workspace-scoped Git pane. Host code owns tile geometry and focus; this
//! module coordinates the shared read demands and lays out the three views.

use std::{
    hash::{Hash, Hasher},
    path::Path,
    rc::Rc,
    time::Duration,
};

use morino_api::git::{
    GitChange, GitCommitFile, GitCommitTarget, GitDiffSide, GitGraphCursor, GitGraphFilter,
    GitGraphQuery, GitPath, GitRepository, GitWorktreeDiffRequest,
};
use morino_i18n::message::MessageId;
use morino_ui_kit::{design::FeedbackLevel, style};
use morino_ui_surface::plugin::{FailureDisposition, LinkPhase};
use nsh_base::ButtonElement;
use nsh_core::prelude::*;

use super::{GitCopy, Submit, head, labels, read_button, tr};
use crate::{
    pane::{GitChangeSide, GitHistoryFile, GitPaneBinding, GitPaneView},
    reader::{GitAction, GitIntent, GitScope, GitView},
    style::dimension::GIT_TOOLBAR_ICON,
    view::{GitFeedback, GitLinkState, GitReconnect, git::GitDockProps},
};

fn branch_name(full_ref: &str) -> String {
    full_ref
        .strip_prefix("refs/heads/")
        .or_else(|| full_ref.strip_prefix("refs/remotes/"))
        .unwrap_or(full_ref)
        .to_owned()
}

mod diff;
mod inspector;
mod layout;
mod log;
mod topology;
mod worktree;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitTile {
    pub scope: GitScope,
    pub target: Option<GitCommitTarget>,
}

/// Tab identity: the scope plus the exact commit (or graph) it shows. Hashing
/// the commit id and comparison base is enough because an equal target has an
/// equal commit.
impl Hash for GitTile {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.scope.hash(state);
        if let Some(target) = &self.target {
            target.commit.oid.hash(state);
            target.range_base.hash(state);
        }
    }
}

pub type Open = Rc<dyn Fn(GitScope, Option<GitCommitTarget>)>;
#[derive(Clone)]
pub struct OpenGitTile(pub Open);

pub fn icon_action(icon: &str, copy: GitCopy, label: MessageId) -> ButtonElement {
    style::toolbar_icon_action(icon, GIT_TOOLBAR_ICON, move || tr(copy, label))
}

#[derive(Clone)]
pub struct TileControls {
    pub open: Open,
    pub open_worktree: Rc<dyn Fn(&Path)>,
    pub toggle_maximized: Rc<dyn Fn()>,
}

/// Everything one rendered Git view needs. Cloning is cheap: every field is a
/// handle to feature-owned state or a host callback.
#[derive(Clone)]
pub(super) struct TileContext {
    pub model: Prop<GitView>,
    pub scoped: Memo<Option<GitTile>>,
    pub pane: GitPaneBinding,
    pub submit: Submit,
    pub copy: GitCopy,
    pub composing: Memo<bool>,
    pub blocked: Memo<bool>,
    pub reload: Signal<u64>,
    pub desired_filter: Memo<GitGraphFilter>,
    pub read: Rc<dyn Fn(GitAction)>,
    worktree: worktree::Preview,
    pub controls: TileControls,
}

pub(super) fn diff_side(side: GitChangeSide) -> GitDiffSide {
    match side {
        GitChangeSide::Staged => GitDiffSide::Staged,
        GitChangeSide::Unstaged => GitDiffSide::Unstaged,
        GitChangeSide::Untracked => GitDiffSide::Untracked,
    }
}

pub(super) fn graph_query(filter: GitGraphFilter, cursor: Option<GitGraphCursor>) -> GitAction {
    GitAction::Graph(GitGraphQuery {
        filter,
        cursor,
        topology: false,
        limit: 100,
    })
}

pub(super) fn repository_of(snapshot: &GitView) -> Option<GitRepository> {
    snapshot
        .overview
        .as_deref()
        .and_then(|overview| overview.repository())
        .cloned()
}

pub(super) fn pane(pane: GitDockProps) -> impl IntoElement {
    let GitDockProps {
        model,
        composing,
        blocked,
        tile,
        pane,
        submit,
        active: _,
        maximized: _,
        controls,
        copy,
    } = pane;

    let scoped = computed(move || {
        let tile = tile.get()?;
        model.with(|m| (m.scope.as_ref() == Some(&tile.scope)).then_some(tile))
    });
    let feedback = use_context::<GitFeedback>();
    let link_state = use_context::<GitLinkState>();
    let reconnect = use_context::<GitReconnect>();
    let read: Rc<dyn Fn(GitAction)> = {
        let submit = submit.clone();
        Rc::new(move |action| {
            let Some(tile) = scoped.get_untracked() else {
                return;
            };
            let generation = model.with_untracked(|m| m.generation);
            let request_kind = action.request_kind();
            if let Err(error) = submit(GitIntent {
                scope: tile.scope,
                generation,
                action,
            }) && let Some(feedback) = &feedback
            {
                let phase = link_state
                    .map(|state| state.0.get_untracked())
                    .unwrap_or(LinkPhase::Connected);
                match morino_ui_surface::plugin::evaluate_error_text(request_kind, &error, phase) {
                    FailureDisposition::Silent => {}
                    FailureDisposition::WakeSilently => {
                        if let Some(reconnect) = &reconnect {
                            (reconnect.0)();
                        }
                    }
                    FailureDisposition::WakeAndNotify(text) => {
                        if let Some(reconnect) = &reconnect {
                            (reconnect.0)();
                        }
                        (feedback.0)(text, FeedbackLevel::Error);
                    }
                    FailureDisposition::Notify(text) => {
                        (feedback.0)(text, FeedbackLevel::Error);
                    }
                }
            }
        })
    };

    crate::view::observe_error(move || model.with(|m| m.error.clone()));
    crate::view::observe_error(move || model.with(|m| m.graph_error.clone()));
    crate::view::observe_error(move || model.with(|m| m.topology_error.clone()));
    crate::view::observe_error(move || model.with(|m| m.timeline_error.clone()));
    crate::view::observe_error(move || model.with(|m| m.setup.refusal.clone()));

    let width_signal = signal(0.0_f32);
    let width = computed(move || width_signal.get());
    let reload = signal(0u64);

    // Search text is stored with the filter; the daemon receives the settled
    // value after a short pause, and clearing the filter clears both.
    let settled_search = signal(pane.state().graph_filter.search.clone().unwrap_or_default());
    let search_revision = signal(0u64);
    let last_raw = signal(pane.state().graph_filter.search.clone().unwrap_or_default());
    let pane_search = pane.clone();
    effect(move || {
        let raw = pane_search
            .state()
            .graph_filter
            .search
            .clone()
            .unwrap_or_default();
        if raw == last_raw.get_untracked() {
            return;
        }
        untracked(|| last_raw.set(raw.clone()));
        let revision = search_revision.get_untracked().wrapping_add(1);
        untracked(|| search_revision.set(revision));
        if raw == settled_search.get_untracked() {
            return;
        }
        set_timeout(Duration::from_millis(175), move || {
            if search_revision.try_get() == Some(revision) {
                settled_search.try_set(raw);
            }
        });
    });
    let pane_filter = pane.clone();
    let desired_filter = computed(move || {
        let mut filter = pane_filter.state().graph_filter;
        filter.search =
            Some(settled_search.get().trim().to_owned()).filter(|text| !text.is_empty());
        filter
    });

    let worktree = worktree::Preview::new(model);
    let ctx = TileContext {
        model,
        worktree,
        scoped,
        pane: pane.clone(),
        submit,
        copy,
        composing,
        blocked,
        reload,
        desired_filter,
        read: read.clone(),
        controls,
    };

    // Exiting and re-entering a view admits one fresh read of what it shows.
    let last_view = signal(None::<GitPaneView>);

    let graph_asked = signal(None::<(GitScope, GitRepository, GitGraphFilter, u64)>);
    let topology_asked = signal(None::<(GitScope, GitRepository, u64)>);
    let changes_asked = signal(None::<(GitScope, GitCommitTarget, u64)>);
    let diff_asked = signal(None::<(GitScope, GitCommitTarget, GitCommitFile, bool, u64)>);
    let worktree_asked = signal(None::<(GitScope, GitPath, GitDiffSide, u64, bool, u64)>);

    // One coordinating effect decides the next visible read. The reader keeps
    // only one job in flight; publishing a result re-runs this effect, which
    // then settles the next demand without independent effects cancelling each
    // other. A commit explicitly selected in the pane (drawer, topology or a
    // restored tile) reads its changes before re-reading the log behind it.
    effect({
        let read = read.clone();
        let pane = pane.clone();
        let pane_effect = pane.clone();
        move || {
            let Some(tile) = scoped.get() else {
                untracked(|| graph_asked.set(None));
                untracked(|| topology_asked.set(None));
                untracked(|| changes_asked.set(None));
                untracked(|| diff_asked.set(None));
                untracked(|| worktree_asked.set(None));
                worktree.clear();
                return;
            };
            let view = pane_effect.state().view;
            let reload_now = reload.get();
            if last_view.get_untracked() != Some(view) {
                untracked(|| last_view.set(Some(view)));
                worktree.clear();
                untracked(|| reload.update(|n| *n = n.wrapping_add(1)));
                return;
            }
            let snapshot = model.with(|m| m.clone());
            if snapshot.loading {
                return;
            }
            if view == GitPaneView::Topology {
                if snapshot.displayed_repository() {
                    if let Some(repo) = repository_of(&snapshot) {
                        let identity = (tile.scope.clone(), repo, reload_now);
                        if topology_asked.get_untracked().as_ref() != Some(&identity) {
                            untracked(|| topology_asked.set(Some(identity)));
                            read(topology::query());
                            return;
                        }
                    }
                } else {
                    untracked(|| topology_asked.set(None));
                    return;
                }
                return;
            }
            if view == GitPaneView::Worktree {
                let state = pane_effect.state();
                if state.worktree_closed {
                    return;
                }
                let Some(selected) = state.files.worktree.clone() else {
                    return;
                };
                let Some(status) = snapshot.displayed_status().cloned() else {
                    return;
                };
                let Some(repo) = repository_of(&snapshot) else {
                    return;
                };
                if selected.workspace != tile.scope.workspace || selected.repository != repo {
                    pane_effect.update(|pane| {
                        pane.files.worktree = None;
                        pane.worktree_closed = false;
                    });
                    return;
                }
                let version = status.version();
                let still_listed = status
                    .paths
                    .iter()
                    .find(|entry| entry.path == selected.path)
                    .is_some_and(|entry| {
                        let conflicted = entry.conflicted
                            || entry.index == GitChange::Unmerged
                            || entry.worktree == GitChange::Unmerged;
                        conflicted
                            || match selected.side {
                                GitChangeSide::Staged => entry.index != GitChange::Unchanged,
                                GitChangeSide::Unstaged => entry.worktree != GitChange::Unchanged,
                                GitChangeSide::Untracked => {
                                    entry.worktree == GitChange::Untracked
                                        && entry.index == GitChange::Unchanged
                                }
                            }
                    });
                if !still_listed {
                    pane_effect.update(|pane| {
                        pane.files.worktree = None;
                        pane.worktree_closed = false;
                    });
                    return;
                }
                if selected.status_version != version {
                    pane_effect.update(|pane| {
                        if let Some(file) = pane.files.worktree.as_mut() {
                            file.status_version = version;
                        }
                    });
                    return;
                }
                let ignore = state.ignore_whitespace;
                let Some(selected) = worktree.demand(
                    selected,
                    snapshot.worktree_diff.as_ref(),
                    ignore,
                    width.get() >= 760. && !state.diff_wrap && !state.diff_split,
                ) else {
                    return;
                };
                let side = diff_side(selected.side);
                let identity = (
                    tile.scope.clone(),
                    selected.path.clone(),
                    side,
                    version,
                    ignore,
                    reload_now,
                );
                if worktree_asked.get_untracked().as_ref() != Some(&identity) {
                    untracked(|| worktree_asked.set(Some(identity)));
                    read(GitAction::WorktreeDiff(GitWorktreeDiffRequest {
                        workspace: tile.scope.workspace.clone(),
                        repository: repo,
                        path: selected.path,
                        side,
                        status_version: version,
                        ignore_whitespace: ignore,
                    }));
                }
                return;
            }

            // 1. An explicit or restored commit target reads its changes first.
            let state = pane_effect.state();

            if let Some(target) = state.selected.clone() {
                let authority =
                    snapshot.knows_commit(&target) || snapshot.target_authority_matches(&target);
                if authority {
                    let changes_ready = snapshot.target.as_ref() == Some(&target)
                        && snapshot.changes.as_ref().is_some_and(|changes| {
                            changes.commit == target.commit
                                && changes.base == target.comparison_base()
                        });
                    if !changes_ready {
                        let needs = snapshot.target.as_ref() != Some(&target)
                            || snapshot.changes.as_ref().is_none_or(|changes| {
                                changes.commit != target.commit
                                    || changes.base != target.comparison_base()
                            });
                        let identity = (tile.scope.clone(), target.clone(), reload_now);
                        let asked = changes_asked.get_untracked().as_ref() == Some(&identity);
                        if needs && !asked {
                            untracked(|| changes_asked.set(Some(identity)));
                            read(GitAction::Changes(target));
                            return;
                        }
                        if needs {
                            // The request was already admitted and either is in
                            // flight or failed; wait for its outcome instead of
                            // re-submitting it in a loop.
                            return;
                        }
                    }
                }
            }

            // 2. The graph page behind the list reads next.
            let Some(repo) = repository_of(&snapshot) else {
                untracked(|| graph_asked.set(None));
                return;
            };
            let filter = desired_filter.get();
            let graph_identity = (tile.scope.clone(), repo, filter.clone(), reload_now);
            if graph_asked.get_untracked().as_ref() != Some(&graph_identity) {
                untracked(|| graph_asked.set(Some(graph_identity)));
                read(graph_query(filter.clone(), None));
                return;
            }

            // 3. Select the newest available commit on first entry or after the
            // list becomes non-empty.
            if state.selected.is_none() {
                let ready = snapshot
                    .graph
                    .as_ref()
                    .filter(|page| !page.value.commits.is_empty())
                    .filter(|page| {
                        page.workspace == tile.scope.workspace
                            && snapshot.graph_filter.as_ref() == Some(&filter)
                    });
                if let Some(page) = ready
                    && let Some(first) = page.value.commits.first().cloned()
                {
                    let target = GitCommitTarget {
                        service: page.service.clone(),
                        workspace: page.workspace.clone(),
                        repository: page.repository.clone(),
                        commit: first,
                        range_base: None,
                    };
                    pane.select_commit(target);
                }
                return;
            }

            let Some(target) = state.selected.clone() else {
                return;
            };
            let changes_ready = snapshot.target.as_ref() == Some(&target)
                && snapshot.changes.as_ref().is_some_and(|changes| {
                    changes.commit == target.commit && changes.base == target.comparison_base()
                });
            if !changes_ready {
                return;
            }
            let Some(changes) = snapshot.changes.clone() else {
                return;
            };
            if changes.files.is_empty() && state.preview_open {
                return;
            }
            // 4. Keep an open preview pointing at a file that exists in the new
            // commit: the same path when possible, otherwise the first file.
            if state.preview_open {
                let valid = state.files.history.as_ref().is_some_and(|history| {
                    history.target == target && changes.files.contains(&history.file)
                });
                if !valid && !changes.files.is_empty() {
                    let previous = state.files.history.as_ref();
                    let file = previous
                        .and_then(|history| {
                            changes
                                .files
                                .iter()
                                .find(|file| file.path == history.file.path)
                                .cloned()
                        })
                        .unwrap_or_else(|| changes.files[0].clone());
                    pane.update(|pane| {
                        pane.files.history = Some(GitHistoryFile {
                            target: target.clone(),
                            file,
                        });
                    });
                    return;
                }
            }
            let Some(history) = state
                .files
                .history
                .clone()
                .filter(|history| history.target == target)
            else {
                return;
            };
            if !state.preview_open || !changes.files.contains(&history.file) {
                return;
            }
            let ignore = state.ignore_whitespace;
            let matches_request = snapshot.diff.as_ref().is_some_and(|diff| {
                diff.oid == target.commit.oid
                    && diff.base == target.comparison_base()
                    && diff.file == history.file
                    && snapshot.diff_ignores_whitespace == ignore
            });
            if matches_request {
                return;
            }
            let identity = (
                tile.scope.clone(),
                target.clone(),
                history.file.clone(),
                ignore,
                reload_now,
            );
            if diff_asked.get_untracked().as_ref() != Some(&identity) {
                untracked(|| diff_asked.set(Some(identity)));
                read(GitAction::Diff(target, history.file, ignore));
            }
        }
    });

    let narrow = computed(move || {
        let width = width.get();
        width > 0.0 && width < 760.0
    });
    let wide = computed(move || {
        let width = width.get();
        width <= 0.0 || width >= 1020.0
    });

    view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .test_id("workspace-git-tile")
        .style_when(move || scoped.get().is_none(), |s| s.hidden())
        .on_layout(move |frame: &Bounds<Points>| {
            let next = frame.size.width.0;
            if width_signal.get_untracked() != next {
                width_signal.set(next);
            }
        })
        .child(log::workspace(ctx, narrow, wide))
}
