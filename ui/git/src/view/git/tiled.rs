//! Workspace-scoped Git pane. Host code owns tile geometry and focus; this
//! module coordinates the shared read demands and lays out the three views.

use std::{rc::Rc, time::Duration};

use nsh_core::prelude::*;
use octarium_api::git::{
    GitChange, GitCommitFile, GitCommitTarget, GitDiffSide, GitGraphFilter, GitGraphQuery,
    GitRepository, GitWorktreeDiffRequest,
};
use octarium_i18n::message::UiText;
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_kit::style::{self, dimension};

use super::{GitCopy, Submit, head, labels, read_button, tr};
use crate::{
    pane::{GitHistoryFile, GitPaneBinding, GitPaneView},
    reader::{GitAction, GitIntent, GitScope, GitView},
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
impl std::hash::Hash for GitTile {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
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

pub fn icon_action(
    icon: &str,
    copy: GitCopy,
    label: octarium_i18n::message::MessageId,
) -> nsh_base::ButtonElement {
    style::toolbar_icon_action(icon, dimension::GIT_TOOLBAR_ICON, move || tr(copy, label))
}

#[derive(Clone)]
pub struct TileControls {
    pub open: Open,
    pub open_worktree: Rc<dyn Fn(&std::path::Path)>,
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
    pub controls: TileControls,
}

pub(super) fn diff_side(side: crate::pane::GitChangeSide) -> GitDiffSide {
    match side {
        crate::pane::GitChangeSide::Staged => GitDiffSide::Staged,
        crate::pane::GitChangeSide::Unstaged => GitDiffSide::Unstaged,
        crate::pane::GitChangeSide::Untracked => GitDiffSide::Untracked,
    }
}

pub(super) fn graph_query(
    filter: GitGraphFilter,
    cursor: Option<octarium_api::git::GitGraphCursor>,
) -> GitAction {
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

pub(super) fn pane(pane: crate::view::git::GitDockProps) -> impl IntoElement {
    let crate::view::git::GitDockProps {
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
    let feedback = use_context::<crate::view::GitFeedback>();
    let read: Rc<dyn Fn(GitAction)> = {
        let submit = submit.clone();
        Rc::new(move |action| {
            let Some(tile) = scoped.get_untracked() else {
                return;
            };
            let generation = model.with_untracked(|m| m.generation);
            if let Err(error) = submit(GitIntent {
                scope: tile.scope,
                generation,
                action,
            }) && let Some(feedback) = &feedback
            {
                (feedback.0)(UiText::verbatim(error), FeedbackLevel::Error);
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
    let pane_search = pane.clone();
    effect(move || {
        let raw = pane_search
            .state()
            .graph_filter
            .search
            .clone()
            .unwrap_or_default();
        let revision = search_revision.get_untracked().wrapping_add(1);
        search_revision.set(revision);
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

    let ctx = TileContext {
        model,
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
    let worktree_asked = signal(
        None::<(
            GitScope,
            octarium_api::git::GitPath,
            GitDiffSide,
            u64,
            bool,
            u64,
        )>,
    );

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
                graph_asked.set(None);
                topology_asked.set(None);
                changes_asked.set(None);
                diff_asked.set(None);
                worktree_asked.set(None);
                return;
            };
            let view = pane_effect.state().view;
            let reload_now = reload.get();
            if last_view.get_untracked() != Some(view) {
                last_view.set(Some(view));
                reload.update(|n| *n = n.wrapping_add(1));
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
                            topology_asked.set(Some(identity));
                            read(topology::query());
                        }
                    }
                } else {
                    topology_asked.set(None);
                }
                return;
            }
            if view == GitPaneView::Worktree {
                let state = pane_effect.state();
                if !state.preview_open {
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
                        pane.preview_open = false;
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
                                crate::pane::GitChangeSide::Staged => {
                                    entry.index != GitChange::Unchanged
                                }
                                crate::pane::GitChangeSide::Unstaged => {
                                    entry.worktree != GitChange::Unchanged
                                }
                                crate::pane::GitChangeSide::Untracked => {
                                    entry.worktree == GitChange::Untracked
                                        && entry.index == GitChange::Unchanged
                                }
                            }
                    });
                if !still_listed {
                    pane_effect.update(|pane| {
                        pane.files.worktree = None;
                        pane.preview_open = false;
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
                let matches = snapshot.worktree_diff.as_ref().is_some_and(|diff| {
                    diff.workspace == tile.scope.workspace
                        && diff.repository == repo
                        && diff.path == selected.path
                        && diff.side == diff_side(selected.side)
                        && diff.status_version == version
                        && diff.ignore_whitespace == ignore
                });
                if matches {
                    return;
                }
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
                    worktree_asked.set(Some(identity));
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
            if state.view != GitPaneView::Graph {
                return;
            }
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
                            changes_asked.set(Some(identity));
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
                graph_asked.set(None);
                return;
            };
            let filter = desired_filter.get();
            let graph_identity = (tile.scope.clone(), repo, filter.clone(), reload_now);
            if graph_asked.get_untracked().as_ref() != Some(&graph_identity) {
                graph_asked.set(Some(graph_identity));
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
                diff_asked.set(Some(identity));
                read(GitAction::Diff(target, history.file, ignore));
            }
        }
    });

    let pane_view = pane.clone();
    let current_view = computed(move || pane_view.state().view);
    let topology_visible = computed({
        let pane = pane.clone();
        move || pane.state().view == GitPaneView::Topology
    });
    let narrow = computed(move || {
        let width = width.get();
        width > 0.0 && width < 760.0
    });
    let wide = computed(move || {
        let width = width.get();
        width <= 0.0 || width >= 1020.0
    });

    let worktree_ctx = ctx.clone();
    // Each view stays mounted; hiding keeps scroll positions, list state and
    // focusable containers alive when another view is visible.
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
        .child(
            view()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .style_when(
                    move || current_view.get() != GitPaneView::Graph,
                    |s| s.hidden(),
                )
                .child(log::graph_view(ctx.clone(), narrow, wide)),
        )
        .child(when(
            move || current_view.get() == GitPaneView::Worktree,
            move || worktree::panel(worktree_ctx.clone(), narrow),
        ))
        .child(
            view()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .style_when(
                    move || current_view.get() != GitPaneView::Topology,
                    |s| s.hidden(),
                )
                .child(topology::panel(
                    ctx.model,
                    ctx.composing,
                    ctx.scoped,
                    topology_visible,
                    ctx.controls.clone(),
                    ctx.pane.clone(),
                    ctx.read.clone(),
                    ctx.copy,
                    ctx.reload,
                )),
        )
}
