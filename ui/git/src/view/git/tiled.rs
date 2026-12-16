//! Workspace-scoped Inspector content. Host code owns only tile geometry and focus.
use std::{rc::Rc, time::Duration};

use nsh_base::{SelectItem, SelectValue, input};
use nsh_core::{
    element::{Painter, canvas},
    prelude::*,
};
use octarium_api::git::{
    GitCommitTarget, GitGraphCursor, GitGraphFilter, GitGraphQuery, GitRepository,
};
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_kit::design::FeedbackLevel;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space};

use super::{
    GitCopy, commit_detail, compact_git_segment, git_field_frame, git_field_icon, git_search_field,
    head, labels, read_button, tr,
};
use crate::{
    graph::{LaneRow, compute_graph_layout},
    pane::{GitPaneBinding, GitPaneView},
    reader::{GitAction, GitIntent, GitScope, GitView},
};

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

pub fn icon_action(icon: &str, copy: GitCopy, label: MessageId) -> nsh_base::ButtonElement {
    style::toolbar_icon_action(icon, dimension::GIT_TOOLBAR_ICON, move || tr(copy, label))
}

#[derive(Clone)]
pub struct TileControls {
    pub open: Open,
    pub open_worktree: Rc<dyn Fn(&std::path::Path)>,
    pub toggle_maximized: Rc<dyn Fn()>,
}

pub(super) fn pane(props: super::GitDockProps) -> impl IntoElement {
    let super::GitDockProps {
        model,
        composing,
        tile,
        pane,
        submit,
        active,
        maximized,
        controls,
        copy,
    } = props;
    let scoped = computed(move || {
        let tile = tile.get()?;
        model.with(|m| (m.scope.as_ref() == Some(&tile.scope)).then_some(tile))
    });
    let pane_view = {
        let pane = pane.clone();
        computed(move || pane.state().view)
    };
    let detail = computed(move || pane_view.get() == GitPaneView::Detail);
    let topology_open = computed(move || pane_view.get() == GitPaneView::Topology);
    let graph_open = computed(move || pane_view.get() == GitPaneView::Graph);
    let detail_target = {
        let pane = pane.clone();
        computed(move || {
            pane.state()
                .selected
                .clone()
                .or_else(|| model.with(scope_commit_target))
        })
    };
    // Restore a detail view whose selection is still empty with the latest
    // commit once the repository history for this workspace is available.
    effect({
        let pane = pane.clone();
        move || {
            let state = pane.state();
            if state.view == GitPaneView::Detail
                && state.selected.is_none()
                && let Some(target) = model.with(scope_commit_target)
            {
                pane.update(|pane| {
                    if pane.view == GitPaneView::Detail && pane.selected.is_none() {
                        pane.selected = Some(target);
                    }
                });
            }
        }
    });
    let target_ready = computed(move || {
        scoped.with(|tile| {
            tile.as_ref()
                .and_then(|tile| tile.target.as_ref())
                .is_some_and(|target| model.with(|m| m.target.as_ref() == Some(target)))
        })
    });
    crate::view::observe_error(move || model.with(|m| m.error.clone()));
    crate::view::observe_error(move || model.with(|m| m.graph_error.clone()));
    crate::view::observe_error(move || model.with(|m| m.topology_error.clone()));
    crate::view::observe_error(move || model.with(|m| m.timeline_error.clone()));
    crate::view::observe_error(move || model.with(|m| m.setup.refusal.clone()));
    let feedback = use_context::<crate::view::GitFeedback>();
    let read = {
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
    // Read the retained tile's latest selection after any competing job settles.
    // Recheck authority and use the reader's then-current generation.
    let attempted = signal(None);
    effect({
        let read = read.clone();
        move || {
            let Some(tile) = scoped.get() else {
                attempted.set(None);
                return;
            };
            if !detail.get() {
                attempted.set(None);
                return;
            }
            let Some(target) = tile.target else {
                attempted.set(None);
                return;
            };
            let intent = model.with(|m| {
                let git = m;
                if git.loading
                    || git.target.as_ref() == Some(&target)
                    || !git.target_authority_matches(&target)
                {
                    return None;
                }
                Some((tile.scope, git.generation, target.clone()))
            });
            if let Some(intent) = intent
                && attempted.get_untracked().as_ref() != Some(&intent)
            {
                attempted.set(Some(intent));
                read(GitAction::Changes(target));
            }
        }
    });
    let refresh = read.clone();
    let graph_reload = signal(0u64);
    let topology_reload = signal(0u64);
    // A view switch is a demand for fresh records: every time the graph or the
    // topology becomes the visible view, one read is admitted. The pane keeps
    // the last accepted records on screen while that read runs.
    let graph_seen = signal(false);
    let topology_seen = signal(false);
    effect(move || {
        if graph_open.get() {
            if !graph_seen.get_untracked() {
                graph_seen.set(true);
                graph_reload.update(|n| *n = n.wrapping_add(1));
            }
        } else {
            graph_seen.set(false);
        }
    });
    effect(move || {
        if topology_open.get() {
            if !topology_seen.get_untracked() {
                topology_seen.set(true);
                topology_reload.update(|n| *n = n.wrapping_add(1));
            }
        } else {
            topology_seen.set(false);
        }
    });
    let repository = repository_authority(model);
    let last_topology = signal(None::<(_, _, u64)>);
    effect({
        let read = read.clone();
        move || {
            let Some(repo) = repository.get() else {
                last_topology.set(None);
                return;
            };
            let Some(scope) = scoped.with(|tile| tile.as_ref().map(|tile| tile.scope.clone()))
            else {
                last_topology.set(None);
                return;
            };
            if !topology_open.get() {
                last_topology.set(None);
                return;
            }
            if model.with(|m| m.loading) {
                return;
            }
            let reload = topology_reload.get();
            let identity = (scope, repo, reload);
            if last_topology.get_untracked().as_ref() == Some(&identity) {
                return;
            }
            last_topology.set(Some(identity));
            read(topology::query());
        }
    });
    let maximize = controls.toggle_maximized.clone();
    let restore = controls.toggle_maximized.clone();
    // Refresh and maximize live on the view selector row: the tile has no
    // second header of its own.
    let actions = view()
        .flex_row()
        .items_center()
        .flex_none()
        .gap(px(space::XXS))
        // A background refresh keeps records on screen, so the row reports it
        // instead of blanking the pane or silently swapping the data. The slot
        // is always reserved so the actions never shift when it appears.
        .child(
            view()
                .flex_none()
                .items_center()
                .justify_center()
                .w(px(dimension::COMPACT_CONTROL_HEIGHT))
                .h(px(dimension::COMPACT_CONTROL_HEIGHT))
                .child(when(
                    move || model.with(|m| m.loading),
                    move || octarium_ui_kit::surface::spinner(dimension::COMPACT_ICON),
                )),
        )
        .child(
            icon_action("refresh-cw", copy, MessageId::GitRefresh).on_press(move || {
                if pane_view.get_untracked() == GitPaneView::Topology {
                    topology_reload.update(|n| *n = n.wrapping_add(1));
                    return;
                }
                if let Some(target) = scoped.get_untracked().and_then(|tile| tile.target) {
                    refresh(GitAction::Changes(target));
                } else {
                    graph_reload.update(|n| *n = n.wrapping_add(1));
                }
            }),
        )
        .child(when(
            move || !maximized.get(),
            move || {
                let maximize = maximize.clone();
                icon_action("maximize", copy, MessageId::GitTileMaximize)
                    .on_press(move || maximize())
            },
        ))
        .child(when(
            move || maximized.get(),
            move || {
                let restore = restore.clone();
                icon_action("minimize", copy, MessageId::GitTileRestore).on_press(move || restore())
            },
        ));
    let tab_type = style::ui_type(style::typography::TAB);
    let tabs = octarium_ui_kit::control::segmented_track()
        .test_id("git-view-selector")
        .gap(px(dimension::SEGMENTED_GROUP_GAP))
        .min_w(px(0.0))
        .max_w(move || {
            // Keep the same room for labels when the UI font is enlarged.
            px(
                dimension::GIT_VIEW_SELECTOR_WIDTH
                    * (tab_type().size / style::typography::TAB.size),
            )
        })
        .flex_1()
        .p(px(space::XXS))
        .child(
            compact_git_segment("files")
                .accessibility_label(move || Some(tr(copy, MessageId::GitTileCommit).into()))
                .selected(move || detail.get())
                .style_when(
                    move || detail.get(),
                    |s| {
                        s.shadow(style::selected_row_shadows())
                            .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
                    },
                )
                .on_press({
                    let open = controls.open.clone();
                    let pane = pane.clone();
                    move || {
                        if let (Some(tile), Some(target)) =
                            (scoped.get_untracked(), detail_target.get_untracked())
                        {
                            let selectable = model.with_untracked(|m| {
                                m.knows_commit(&target) || m.target_authority_matches(&target)
                            });
                            if selectable {
                                open(tile.scope, Some(target));
                            } else {
                                pane.update(|pane| {
                                    pane.selected = Some(target);
                                    pane.view = GitPaneView::Detail;
                                });
                            }
                        }
                    }
                })
                .disabled(move || detail_target.get().is_none())
                .child(text(move || tr(copy, MessageId::GitTileCommit)).truncate()),
        )
        .child(
            compact_git_segment("git-branch")
                .accessibility_label(move || Some(tr(copy, MessageId::GitTileGraph).into()))
                .selected(move || graph_open.get())
                .style_when(
                    move || graph_open.get(),
                    |s| {
                        s.shadow(style::selected_row_shadows())
                            .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
                    },
                )
                .on_press({
                    let pane = pane.clone();
                    move || {
                        pane.update(|pane| pane.view = GitPaneView::Graph);
                    }
                })
                .child(text(move || tr(copy, MessageId::GitTileGraph)).truncate()),
        )
        .child(
            compact_git_segment("worktree")
                .accessibility_label(move || Some(tr(copy, MessageId::GitTopology).into()))
                .selected(move || topology_open.get())
                .style_when(
                    move || topology_open.get(),
                    |s| {
                        s.shadow(style::selected_row_shadows())
                            .style_when(dark, |s| s.shadow(style::selected_row_shadows_for(true)))
                    },
                )
                .on_press({
                    let pane = pane.clone();
                    move || {
                        if scoped.get_untracked().is_some() {
                            pane.update(|pane| pane.view = GitPaneView::Topology);
                        }
                    }
                })
                .child(text(move || tr(copy, MessageId::GitTopology)).truncate()),
        );
    let detail_files = computed(move || {
        model.with(|m| {
            m.changes
                .as_ref()
                .map(|changes| changes.files.len())
                .unwrap_or(0)
        })
    });
    let detail_totals =
        computed(move || model.with(|m| m.changes.as_deref().and_then(super::commit_line_totals)));
    let detail_header = detail_metadata(model, scoped, controls.open.clone(), copy);
    let detail_body = view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .style_when(move || !detail.get(), |s| s.hidden())
        .child(
            view()
                .min_w(px(0.0))
                .px(px(space::MD))
                .py(px(space::SM))
                .child(
                    view()
                        .flex_col()
                        .gap(px(space::XS))
                        .bg(style::wash_surface())
                        .rounded(px(style::shape::DRAWER_GROUP))
                        .border(px(dimension::BORDER))
                        .border_color(style::line_border())
                        .px(px(space::MD))
                        .py(px(space::SM))
                        .child(
                            text(move || {
                                scoped
                                    .get()
                                    .and_then(|tile| tile.target)
                                    .map(|t| t.commit.subject)
                                    .unwrap_or_default()
                            })
                            .modern_type(style::typography::HEADING),
                        )
                        .child(
                            text(move || {
                                scoped
                                    .get()
                                    .and_then(|tile| tile.target)
                                    .map(|t| {
                                        head::commit_meta(
                                            copy,
                                            &t.commit.oid,
                                            &t.commit.author,
                                            t.commit.committed_at,
                                        )
                                    })
                                    .unwrap_or_default()
                            })
                            .modern_secondary()
                            .tabular_nums(),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(space::XS))
                                .flex_wrap()
                                .child(each(
                                    move || {
                                        scoped
                                            .get()
                                            .and_then(|tile| tile.target)
                                            .map(|target| target.commit.parents)
                                            .unwrap_or_default()
                                    },
                                    |oid| oid.clone(),
                                    |oid, _| {
                                        let label = computed(move || {
                                            format!("↑ {}", head::short_oid(&oid.get()))
                                        });
                                        octarium_ui_kit::badge::chip(
                                            octarium_ui_kit::badge::BadgeTone::Neutral,
                                        )
                                        .child(
                                            text(move || label.get())
                                                .modern_type(style::typography::SECONDARY)
                                                .tabular_nums(),
                                        )
                                    },
                                ))
                                .child(when(
                                    move || detail_files.get() > 0,
                                    move || {
                                        octarium_ui_kit::badge::chip(
                                            octarium_ui_kit::badge::BadgeTone::Neutral,
                                        )
                                        .child(
                                            style::icon("file")
                                                .size(px(dimension::COMPACT_ICON))
                                                .text_color(style::color(ColorRole::Quiet)),
                                        )
                                        .child(
                                            text(move || detail_files.get().to_string())
                                                .modern_type(style::typography::SECONDARY)
                                                .tabular_nums(),
                                        )
                                    },
                                ))
                                .child(when(
                                    move || detail_totals.get().is_some(),
                                    move || {
                                        super::line_counts(detail_totals.get().unwrap_or_default())
                                    },
                                )),
                        )
                        .child(detail_header),
                ),
        )
        .child(when(
            move || detail.get() && !target_ready.get() && model.with(|m| m.loading),
            move || {
                octarium_ui_kit::surface::loading_state(move || tr(copy, MessageId::GitLoading))
            },
        ))
        .child(
            view()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .style_when(move || !target_ready.get(), |s| s.hidden())
                .child(commit_detail(
                    model,
                    submit.clone(),
                    computed(move || !target_ready.get() || model.with(|m| m.loading)),
                    copy,
                    Some(maximized),
                    None,
                )),
        );
    let hide_graph = computed(move || detail.get() || topology_open.get());
    let graph_body = graph(
        model,
        scoped,
        hide_graph,
        read.clone(),
        controls.open.clone(),
        copy,
        pane.clone(),
        graph_reload,
    );
    let topology_body = topology::panel(
        model,
        composing,
        scoped,
        topology_open,
        controls,
        pane,
        read,
        copy,
    );
    view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .style_when(move || scoped.get().is_none(), |s| s.hidden())
        .test_id("workspace-git-tile")
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_none()
                .gap(px(space::SM))
                .px(px(space::SM))
                .py(px(space::XXS))
                .min_w(px(0.0))
                .justify_between()
                .bg(style::wash_surface())
                .border_b(px(dimension::BORDER))
                .border_color(style::line_border())
                .child(tabs)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_shrink(1.0)
                        .max_w(relative(0.34))
                        .min_w(px(0.0))
                        .gap(px(space::XS))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .gap(px(space::XS))
                                .bg(style::wash_surface())
                                .rounded_full()
                                .border(px(dimension::BORDER))
                                .border_color(move || {
                                    if active.get() {
                                        style::focus_border()
                                    } else {
                                        style::line_border()
                                    }
                                })
                                .px(px(space::SM))
                                .py(px(space::XXS))
                                .child(
                                    git_field_icon("git-branch")
                                        .text_color(style::color(ColorRole::Link)),
                                )
                                .child(
                                    text(move || head::title(model, copy))
                                        .modern_secondary()
                                        .min_w(px(0.0))
                                        .truncate(),
                                ),
                        )
                        .child(actions),
                ),
        )
        .child(when(
            move || {
                detail.get()
                    && scoped.get().and_then(|t| t.target).is_some_and(|target| {
                        model.with(|m| !m.loading && !m.target_authority_matches(&target))
                    })
            },
            move || {
                octarium_ui_kit::surface::pane_notice(ColorRole::Warning, move || {
                    tr(copy, MessageId::GitCommitSelectionExpired)
                })
            },
        ))
        .child(detail_body)
        .child(graph_body)
        .child(topology_body)
}

fn detail_metadata(
    model: Prop<GitView>,
    tile: Memo<Option<GitTile>>,
    open: Open,
    copy: GitCopy,
) -> impl IntoElement {
    let selected = computed(move || tile.get().and_then(|t| t.target));
    let changes = computed(move || {
        model.with(|m| {
            (m.target.as_ref() == selected.get().as_ref())
                .then(|| m.changes.clone())
                .flatten()
        })
    });
    let candidates = computed(move || {
        model.with(|m| {
            let git = m;
            let Some(target) = selected.get() else {
                return Vec::new();
            };
            let commits = git
                .graph
                .as_ref()
                .filter(|s| {
                    s.repository == target.repository
                        && s.service == target.service
                        && s.workspace == target.workspace
                        && s.value.commits.contains(&target.commit)
                })
                .map(|s| &s.value.commits)
                .or_else(|| {
                    git.snapshot
                        .as_ref()
                        .filter(|s| {
                            s.repository == target.repository
                                && s.service == target.service
                                && s.workspace == target.workspace
                        })
                        .map(|s| &s.value.log)
                });
            commits.map_or_else(Vec::new, |commits| {
                commits
                    .iter()
                    .map(|commit| GitCommitTarget {
                        commit: commit.clone(),
                        range_base: None,
                        ..target.clone()
                    })
                    .filter(|t| git.knows_commit(t))
                    .collect()
            })
        })
    });
    let adjacent = move |older: bool| {
        candidates.with(|targets| {
            let selected = selected.get()?;
            let index = targets
                .iter()
                .position(|t| t.commit.oid == selected.commit.oid)?;
            let index = if older {
                index.checked_add(1)?
            } else {
                index.checked_sub(1)?
            };
            targets.get(index).cloned()
        })
    };
    let navigate = |icon, label, older| {
        let open = open.clone();
        icon_action(icon, copy, label)
            .disabled(move || adjacent(older).is_none())
            .on_press(move || {
                if let (Some(tile), Some(target)) = (tile.get_untracked(), adjacent(older)) {
                    open(tile.scope, Some(target));
                }
            })
    };
    view()
        .flex_col()
        .gap(px(space::XS))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::XS))
                .child(navigate("arrow-up", MessageId::GitNewerCommit, false))
                .child(navigate("arrow-down", MessageId::GitOlderCommit, true))
                .child(style::toolbar_copy_action(
                    dimension::GIT_TOOLBAR_ICON,
                    move || tr(copy, MessageId::GitCopyCommitSha),
                    move || {
                        if let Some(target) = selected.get_untracked() {
                            drop(nsh_core::element::set_clipboard_text(target.commit.oid));
                            true
                        } else {
                            false
                        }
                    },
                ))
                .child(
                    text(move || {
                        changes.with(|c| {
                            c.as_ref()
                                .map(|c| c.author_email.clone())
                                .unwrap_or_default()
                        })
                    })
                    .truncate()
                    .modern_secondary(),
                )
                .child(dynamic(move || {
                    changes
                        .with(|c| super::commit_line_totals(c.as_deref()?).map(super::line_counts))
                })),
        )
        .child(when(
            move || changes.with(|c| c.as_ref().is_some_and(|c| !c.body.is_empty())),
            move || {
                style::quiet_scroll().max_h(px(92.0)).child(
                    text(move || {
                        changes.with(|c| c.as_ref().map(|c| c.body.clone()).unwrap_or_default())
                    })
                    .modern_secondary(),
                )
            },
        ))
        .child(when(
            move || changes.with(|c| c.as_ref().is_some_and(|c| !c.refs.is_empty())),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(space::XS))
                    .flex_wrap()
                    .child(each(
                        move || {
                            changes.with(|c| c.as_ref().map(|c| c.refs.clone()).unwrap_or_default())
                        },
                        String::clone,
                        |reference, _| {
                            let role = computed(move || labels::branch_role(&reference.get()));
                            let label = computed(move || {
                                let reference = reference.get();
                                reference
                                    .strip_prefix("refs/heads/")
                                    .or_else(|| reference.strip_prefix("refs/remotes/"))
                                    .unwrap_or(&reference)
                                    .to_owned()
                            });
                            labels::branch_chip(move || label.get(), move || role.get())
                        },
                    ))
            },
        ))
        .child(
            style::quiet_scroll_x().child(view().flex_row().gap(px(space::XS)).child(each(
                move || selected.get().map(|t| t.commit.parents).unwrap_or_default(),
                String::clone,
                move |oid, _| {
                    let open = open.clone();
                    let target = computed(move || {
                        let oid = oid.get();
                        candidates
                            .with(|ts| ts.iter().find(|t| t.commit.oid == oid).cloned())
                            .or_else(|| {
                                let child = selected.get()?;
                                let commit = changes.with(|changes| {
                                    changes
                                        .as_ref()?
                                        .parent_commits
                                        .iter()
                                        .find(|p| p.oid == oid)
                                        .cloned()
                                })?;
                                Some(GitCommitTarget {
                                    commit,
                                    range_base: None,
                                    ..child
                                })
                            })
                    });
                    read_button()
                        .disabled(move || target.get().is_none())
                        .on_press(move || {
                            if let (Some(tile), Some(target)) =
                                (tile.get_untracked(), target.get_untracked())
                            {
                                open(tile.scope, Some(target));
                            }
                        })
                        .child(
                            text(move || head::short_oid(&oid.get()))
                                .modern_secondary()
                                .tabular_nums(),
                        )
                },
            ))),
        )
}

mod topology;

const ROW: f32 = 40.0;
const LANE_STEP: f32 = 13.0;
const LANES_INSET: f32 = 10.0;
const GRAPH_TABLE_AT: f32 = 620.0;
const MAX_LANES: usize = 16;

#[derive(Clone, Copy, PartialEq)]
struct GraphColumns {
    rail: f32,
    step: f32,
    author: f32,
    time: f32,
    sha: f32,
}

impl GraphColumns {
    fn fit(width: f32, lanes: usize) -> Self {
        let lanes = lanes.clamp(1, MAX_LANES) as f32;
        let roomy = ((width - GRAPH_TABLE_AT) / 180.0).clamp(0.0, 1.0);
        let ideal_rail = LANES_INSET + lanes * LANE_STEP;
        let rail = if width >= GRAPH_TABLE_AT {
            ideal_rail.clamp(60.0 + 28.0 * roomy, 106.0 + 54.0 * roomy)
        } else {
            ideal_rail.min((width * 0.28).max(LANES_INSET + LANE_STEP))
        };
        Self {
            rail,
            step: ((rail - LANES_INSET) / lanes).min(LANE_STEP),
            author: 64.0 + 20.0 * roomy,
            time: 64.0 + 18.0 * roomy,
            sha: 62.0 + 4.0 * roomy,
        }
    }
}

type Read = Rc<dyn Fn(GitAction)>;

/// Default commit for the review tab: the newest commit the current live
/// observation exposes. Used only when the pane has no retained selection.
fn scope_commit_target(model: &GitView) -> Option<GitCommitTarget> {
    let workspace = model.scope.as_ref()?.workspace.clone();
    if let Some(snapshot) = model.snapshot.as_ref()
        && snapshot.workspace == workspace
        && let Some(commit) = snapshot.value.log.first().cloned()
    {
        return Some(GitCommitTarget {
            service: snapshot.service.clone(),
            workspace: snapshot.workspace.clone(),
            repository: snapshot.repository.clone(),
            commit,
            range_base: None,
        });
    }
    if let Some(graph) = model.graph.as_ref()
        && graph.workspace == workspace
        && let Some(commit) = graph.value.commits.first().cloned()
    {
        return Some(GitCommitTarget {
            service: graph.service.clone(),
            workspace: graph.workspace.clone(),
            repository: graph.repository.clone(),
            commit,
            range_base: None,
        });
    }
    if let Some(topology) = model.topology.as_ref()
        && topology.workspace == workspace
    {
        let node = topology
            .value
            .nodes
            .iter()
            .find(|node| topology.value.baseline.as_deref() == Some(node.branch.reference.as_str()))
            .or_else(|| topology.value.nodes.first())?;
        return Some(GitCommitTarget {
            service: topology.service.clone(),
            workspace: topology.workspace.clone(),
            repository: topology.repository.clone(),
            commit: node.tip.clone(),
            range_base: None,
        });
    }
    None
}

// Live overview proves the repository belongs to this attachment. A retained
// tile can outlive a repository disappearing and reappearing.
fn repository_authority(model: Prop<GitView>) -> Memo<Option<GitRepository>> {
    computed(move || {
        model.with(|m| {
            m.overview
                .as_deref()
                .and_then(|overview| overview.repository())
                .cloned()
        })
    })
}

#[allow(clippy::too_many_arguments)] // Keep graph inputs and actions explicit.
fn graph(
    model: Prop<GitView>,
    tile: Memo<Option<GitTile>>,
    hidden: Memo<bool>,
    read: Read,
    open: Open,
    copy: GitCopy,
    pane: GitPaneBinding,
    reload: Signal<u64>,
) -> impl IntoElement {
    let width = signal(0.0_f32);
    let table = computed(move || width.get() >= GRAPH_TABLE_AT);
    let filter = {
        let pane = pane.clone();
        computed(move || pane.state().graph_filter)
    };
    let branch = computed(move || filter.get().branch);
    let linear = computed(move || filter.get().first_parent);
    let initial = pane.state().graph_filter;
    let search = signal(initial.search.unwrap_or_default());
    let settled_search = signal(search.get_untracked());
    let search_revision = signal(0u64);
    let asked = signal(None::<(u64, GitGraphCursor)>);
    let desired = computed(move || GitGraphFilter {
        branch: branch.get(),
        search: Some(settled_search.get().trim().to_owned()).filter(|text| !text.is_empty()),
        first_parent: linear.get(),
    });
    let repository = repository_authority(model);
    let last_query = signal(None::<(_, _, _, u64)>);
    let graph_ready = computed(move || {
        model.with(|m| m.graph.is_some() && m.graph_filter.as_ref() == Some(&desired.get()))
    });
    let scroll = element_ref();
    effect({
        let read = read.clone();
        move || {
            let Some(repo) = repository.get() else {
                last_query.set(None);
                return;
            };
            let Some(scope) = tile.with(|tile| tile.as_ref().map(|t| t.scope.clone())) else {
                last_query.set(None);
                return;
            };
            if hidden.get() || model.with(|m| m.loading) {
                return;
            }
            let query = desired.get();
            let reload = reload.get();
            let previous = last_query.get_untracked();
            let identity = (scope, repo, query.clone(), reload);
            if previous.as_ref() != Some(&identity) {
                // Any new project, repository, filter or explicit reload is a
                // demand for records; records already accepted for this exact
                // demand are never re-read.
                last_query.set(Some(identity));
                asked.set(None);
                scroll.scroll_to_offset(px(0.0), false);
                read(graph_action(query, None));
            }
        }
    });
    let rows = computed(move || {
        if !graph_ready.get() {
            return vec![];
        }
        model.with(|m| {
            let Some(snapshot) = &m.graph else {
                return vec![];
            };
            let commits = &snapshot.value.commits;
            // A filtered list omits intermediate edges: do not draw a rail
            // through an ancestor that the current search has hidden.
            let mut layout_input = commits.clone();
            let query = desired.get();
            if query.search.is_some() {
                let visible = commits
                    .iter()
                    .map(|commit| commit.oid.as_str())
                    .collect::<std::collections::HashSet<_>>();
                for commit in &mut layout_input {
                    if query.first_parent {
                        commit.parents.truncate(1);
                    }
                    commit.parents.retain(|oid| visible.contains(oid.as_str()));
                }
            }
            compute_graph_layout(&layout_input, query.first_parent)
                .into_iter()
                .zip(commits.iter().cloned())
                .map(|(rail, commit)| {
                    let target = GitCommitTarget {
                        workspace: snapshot.workspace.clone(),
                        service: snapshot.service.clone(),
                        repository: snapshot.repository.clone(),
                        commit,
                        range_base: None,
                    };
                    (Rc::new(rail), target)
                })
                .collect::<Vec<_>>()
        })
    });
    let branch_tips = computed(move || {
        model.with(|m| {
            let mut tips = std::collections::HashMap::<String, Vec<RefTip>>::new();
            let head = head::head_of(m);
            let head_branch = head.and_then(|h| h.branch.as_deref());
            let head_oid = head.and_then(|h| h.oid.as_ref());
            if let Some(oid) = head_oid {
                let label = tr(copy, MessageId::GitHeadTag);
                tips.insert(
                    oid.clone(),
                    vec![RefTip {
                        label: head_branch
                            .map_or_else(|| label.clone(), |branch| format!("{label} → {branch}")),
                        role: ColorRole::Accent,
                    }],
                );
            }
            if let Some(graph) = &m.graph {
                for branch in &graph.value.branches {
                    if Some(&branch.oid) == head_oid
                        && branch.reference.strip_prefix("refs/heads/") == head_branch
                        && head_branch.is_some()
                    {
                        continue;
                    }
                    let tips = tips.entry(branch.oid.clone()).or_default();
                    if tips.len() < 3 {
                        tips.push(RefTip {
                            label: branch_name(&branch.reference),
                            role: labels::branch_role(&branch.reference),
                        });
                    }
                }
            }
            tips
        })
    });
    let columns = computed(move || {
        rows.with(|rows| {
            let lanes = rows
                .iter()
                .flat_map(|(row, _)| {
                    std::iter::once(row.lane)
                        .chain(row.rails.iter().chain(&row.parents).map(|entry| entry.0))
                })
                .max()
                .unwrap_or(0);
            GraphColumns::fit(width.get(), lanes.saturating_add(1))
        })
    });
    let can_page = computed(move || {
        graph_ready.get()
            && model.with(|m| {
                let git = m;
                !git.loading
                    && git
                        .graph
                        .as_ref()
                        .is_some_and(|page| page.value.next.is_some())
            })
    });
    // Local branches carry the filter; remote-only graphs fall back to remotes.
    let branches = computed(move || {
        model.with(|m| {
            let mut local = Vec::new();
            let mut all = Vec::new();
            if let Some(page) = &m.graph {
                for branch in &page.value.branches {
                    let entry = (branch.reference.clone(), branch_name(&branch.reference));
                    all.push(entry.clone());
                    if !branch.remote {
                        local.push(entry);
                    }
                }
            }
            if local.is_empty() { all } else { local }
        })
    });
    let load_older = {
        let read = read.clone();
        move |automatic: bool| {
            // Keep the accepted page and cursor available for an explicit
            // retry, but do not spin on backend errors at the scroll edge.
            if !can_page.get_untracked()
                || (automatic && model.with_untracked(|m| m.graph_error.is_some()))
            {
                return;
            }
            if let Some((revision, cursor)) = model.with_untracked(|m| {
                let graph = m.graph.as_ref()?;
                Some((graph.revision, graph.value.next.clone()?))
            }) && (!automatic
                || asked.get_untracked().as_ref() != Some(&(revision, cursor.clone())))
            {
                asked.set(Some((revision, cursor.clone())));
                read(graph_action(desired.get_untracked(), Some(cursor)));
            }
        }
    };
    // The window's own commit is the graph's selection until the reader moves
    // it, so returning from the detail still shows which commit is open.
    let selected = signal(pane.state().selected);
    let preview = computed(move || {
        let target = selected.get()?;
        rows.with(|rows| rows.iter().any(|(_, row)| row == &target).then_some(target))
    });
    let graph_focus = element_ref();
    let show_commit = {
        let open = open.clone();
        move |target: GitCommitTarget| {
            if let Some(tile) = tile.get_untracked() {
                open(tile.scope, Some(target));
            }
        }
    };
    let show_key = show_commit.clone();
    let scroll_older = load_older.clone();
    let loading_empty = computed(move || {
        rows.with(Vec::is_empty) && model.with(|m| m.loading && m.graph_error.is_none())
    });
    let list = list(
        move || rows.with(Vec::len),
        move |position| {
            let show_commit = show_commit.clone();
            let row = computed(move || rows.with(|rows| rows.get(position.index()).cloned()));
            view().min_w(px(0.0)).child(each(
                move || row.get().into_iter().collect::<Vec<_>>(),
                |(_, t)| t.commit.oid.clone(),
                move |entry, _| {
                    let show_commit = show_commit.clone();
                    view()
                        .h(px(ROW))
                        .w_full()
                        .min_w(px(0.0))
                        .px(px(space::XS))
                        .rounded(px(style::shape::CODE))
                        .style_when(move || table.get(), |s| s.rounded(px(0.0)))
                        .items_center()
                        .flex_row()
                        .hover(|s| s.bg(style::wash_surface()))
                        .optional_label(move || {
                            entry.with(|(_, target)| {
                                Some(
                                    format!(
                                        "{} · {}",
                                        target.commit.subject,
                                        head::short_oid(&target.commit.oid)
                                    )
                                    .into(),
                                )
                            })
                        })
                        .style_when(
                            move || preview.with(|p| p.as_ref() == Some(&entry.get().1)),
                            |s| {
                                s.bg(style::color(ColorRole::SelectedRow))
                                    .border_color(style::selection_border())
                                    .shadow(style::selected_row_shadows())
                                    .style_when(dark, |s| {
                                        s.shadow(style::selected_row_shadows_for(true))
                                    })
                            },
                        )
                        .on_press(move |_: &nsh_core::element::PressEvent| {
                            let target = entry.get_untracked().1;
                            selected.set(Some(target.clone()));
                            graph_focus.focus();
                            // A click asks this window for that commit: the same
                            // retarget the selector uses, so the detail, its title
                            // and the tab label move together.
                            show_commit(target);
                        })
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(space::SM))
                                .w_full()
                                .min_w(px(0.0))
                                .child(
                                    canvas(move || {
                                        let (row, target) = entry.get();
                                        paint(
                                            &row,
                                            target.commit.parents.len() > 1,
                                            head::is_head(model, &target.commit.oid),
                                            columns.get().step,
                                        )
                                    })
                                    .w(move || px(columns.get().rail))
                                    .h(px(ROW))
                                    .flex_none()
                                    .overflow_hidden(),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .items_center()
                                        .gap(px(space::SM))
                                        .style_when(move || !table.get(), |s| s.hidden())
                                        .child(graph_subject(entry, branch_tips))
                                        .child(graph_cell(
                                            move || entry.get().1.commit.author,
                                            move || columns.get().author,
                                        ))
                                        .child(
                                            graph_cell(
                                                move || {
                                                    head::commit_time(
                                                        copy,
                                                        entry.get().1.commit.committed_at,
                                                    )
                                                },
                                                move || columns.get().time,
                                            )
                                            .text_right(),
                                        )
                                        .child(
                                            graph_cell(
                                                move || {
                                                    head::short_oid(&entry.get().1.commit.oid)
                                                        .to_owned()
                                                },
                                                move || columns.get().sha,
                                            )
                                            .text_right()
                                            .style_when(
                                                move || {
                                                    preview.with(|p| {
                                                        p.as_ref() == Some(&entry.get().1)
                                                    })
                                                },
                                                |s| s.text_color(style::color(ColorRole::Link)),
                                            ),
                                        ),
                                )
                                .child(
                                    view()
                                        .style_when(move || table.get(), |s| s.hidden())
                                        .flex_col()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(space::XS))
                                                .child(
                                                    text(move || entry.get().1.commit.subject)
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .truncate(),
                                                )
                                                .child(
                                                    text(move || {
                                                        head::short_oid(&entry.get().1.commit.oid)
                                                    })
                                                    .flex_none()
                                                    .modern_secondary()
                                                    .tabular_nums()
                                                    .text_color(style::color(ColorRole::Link)),
                                                ),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(space::XS))
                                                .child(
                                                    text(move || {
                                                        let commit = entry.get().1.commit;
                                                        format!(
                                                            "{} · {}",
                                                            commit.author,
                                                            head::commit_time(
                                                                copy,
                                                                commit.committed_at
                                                            )
                                                        )
                                                    })
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .truncate()
                                                    .modern_secondary()
                                                    .tabular_nums(),
                                                )
                                                .child(
                                                    view()
                                                        .flex_row()
                                                        .items_center()
                                                        .gap(px(space::XS))
                                                        .min_w(px(0.0))
                                                        .max_w(relative(0.4))
                                                        .child(each(
                                                            move || {
                                                                branch_tips.with(|tips| {
                                                                    tips.get(
                                                                        &entry.get().1.commit.oid,
                                                                    )
                                                                    .cloned()
                                                                    .unwrap_or_default()
                                                                })
                                                            },
                                                            |tip| tip.label.clone(),
                                                            move |tip, _| {
                                                                labels::branch_chip(
                                                                    move || tip.get().label.clone(),
                                                                    move || tip.get().role,
                                                                )
                                                            },
                                                        )),
                                                ),
                                        ),
                                ),
                        )
                },
            ))
        },
    )
    .element_ref(&scroll)
    .estimated_item_size(px(ROW))
    .load_more_threshold(0.5)
    .on_load_more(move || {
        if !hidden.get_untracked() && tile.get_untracked().is_some() {
            scroll_older(true);
        }
    })
    .keys(move || {
        rows.with(|rows| {
            rows.iter()
                .map(|(_, t)| t.commit.oid.clone())
                .collect::<Vec<_>>()
        })
    })
    .flex_1()
    .min_h(px(0.0));
    let yield_keyboard = use_context::<octarium_ui_kit::occlusion::KeyboardYield>();
    let branch_open = signal(false);
    view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .style_when(move || hidden.get(), |s| s.hidden())
        .on_layout(move |frame: &Bounds<Points>| {
            if width.get_untracked() != frame.size.width.0 {
                width.set(frame.size.width.0);
            }
        })
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::XS))
                .px(px(space::SM))
                .py(px(space::XS))
                .border_b(px(dimension::BORDER))
                .border_color(style::line_border())
                .child(
                    style::menu_select(dimension::GIT_GRAPH_FILTER_POPUP)
                        .align(Align::Start)
                        .w(relative(0.35))
                        .max_w(px(dimension::GIT_GRAPH_FILTER_MAX))
                        .min_w(px(0.0))
                        .items(move || {
                            let mut items = vec![SelectItem::new(
                                "",
                                tr(copy, MessageId::GitGraphAllBranches),
                            )];
                            model.with(|m| {
                                if let Some(page) = &m.graph {
                                    items.extend(page.value.branches.iter().map(|b| {
                                        SelectItem::new(
                                            b.reference.clone(),
                                            branch_name(&b.reference),
                                        )
                                    }));
                                }
                            });
                            items
                        })
                        .value(move || {
                            SelectValue::Controlled(Some(branch.get().unwrap_or_default().into()))
                        })
                        .accessibility_label(move || Some(tr(copy, MessageId::GitBranches).into()))
                        .on_change({
                            let pane = pane.clone();
                            move |value: &Option<SharedString>| {
                                pane.update(|pane| {
                                    pane.graph_filter.branch = value
                                        .as_ref()
                                        .map(ToString::to_string)
                                        .filter(|value| !value.is_empty());
                                });
                            }
                        })
                        .on_open_change(move |event: &nsh_base::SelectEvent| {
                            if let nsh_base::SelectEvent::OpenChange(open, _) = event {
                                branch_open.set(*open);
                            }
                        })
                        .trigger(
                            git_field_frame(view().flex_row().items_center().w_full())
                                .gap(px(space::XS))
                                .hover(|s| s.border_color(style::color(ColorRole::InputBorder)))
                                .style_when(
                                    move || branch_open.get(),
                                    |s| s.border_color(style::color(ColorRole::Focus)),
                                )
                                .child(when(
                                    move || width.get() * 0.35 >= 132.0,
                                    || git_field_icon("git-branch"),
                                ))
                                .child(
                                    text(move || {
                                        if let Some(reference) = branch.get() {
                                            branch_name(&reference)
                                        } else {
                                            let title = tr(copy, MessageId::GitGraphAllBranches);
                                            let count = model.with(|m| {
                                                m.graph.as_ref().map(|g| g.value.branches.len())
                                            });
                                            count.filter(|n| *n > 0).map_or_else(
                                                || title.clone(),
                                                |n| format!("{title} ({n})"),
                                            )
                                        }
                                    })
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate(),
                                )
                                .child(git_field_icon("chevron-down")),
                        ),
                )
                .child(
                    git_search_field(
                        input()
                            .focus(|s| s.border_color(style::color(ColorRole::Focus)))
                            .label(move || tr(copy, MessageId::GitGraphSearch))
                            .placeholder(move || tr(copy, MessageId::GitGraphSearch))
                            .value(move || search.get())
                            .on_focus(move || {
                                if let Some(yield_keyboard) = &yield_keyboard {
                                    (yield_keyboard.0)();
                                }
                            })
                            .on_change({
                                let pane = pane.clone();
                                move |value: &str| {
                                    let value = value[..value.floor_char_boundary(256)].to_owned();
                                    search.set(value.clone());
                                    pane.update(|pane| {
                                        pane.graph_filter.search = Some(value.clone());
                                    });
                                    let revision = search_revision.get_untracked().wrapping_add(1);
                                    search_revision.set(revision);
                                    set_timeout(Duration::from_millis(175), move || {
                                        if search_revision.try_get() == Some(revision) {
                                            settled_search.try_set(value);
                                        }
                                    });
                                }
                            }),
                    )
                    .flex_1()
                    .style_when(
                        move || table.get(),
                        |s| s.max_w(px(dimension::GIT_GRAPH_SEARCH_MAX)),
                    ),
                )
                .child(
                    view()
                        .style_when(move || !table.get(), |s| s.hidden())
                        .flex_1(),
                )
                .child(
                    octarium_ui_kit::control::segmented_track()
                        .flex_none()
                        .gap(px(dimension::SEGMENTED_GROUP_GAP))
                        .p(px(space::XXS))
                        .child(
                            icon_action("git-branch", copy, MessageId::GitGraphAllParents)
                                .selected(move || !linear.get())
                                .style_when(
                                    move || !linear.get(),
                                    |s| {
                                        s.shadow(style::selected_row_shadows())
                                            .style_when(dark, |s| {
                                                s.shadow(style::selected_row_shadows_for(true))
                                            })
                                    },
                                )
                                .on_press({
                                    let pane = pane.clone();
                                    move || {
                                        pane.update(|pane| pane.graph_filter.first_parent = false);
                                    }
                                }),
                        )
                        .child(
                            icon_action("list", copy, MessageId::GitTileLinear)
                                .selected(move || linear.get())
                                .style_when(
                                    move || linear.get(),
                                    |s| {
                                        s.shadow(style::selected_row_shadows())
                                            .style_when(dark, |s| {
                                                s.shadow(style::selected_row_shadows_for(true))
                                            })
                                    },
                                )
                                .on_press({
                                    let pane = pane.clone();
                                    move || {
                                        pane.update(|pane| pane.graph_filter.first_parent = true);
                                    }
                                }),
                        ),
                )
                .child(
                    icon_action("chevron-down", copy, MessageId::GitGraphMore)
                        .disabled(move || !can_page.get())
                        .on_press(move || load_older(false)),
                ),
        )
        .child(
            view()
                .flex_row()
                .flex_none()
                .items_center()
                .px(px(space::SM))
                .py(px(space::XS))
                .border_b(px(dimension::BORDER))
                .border_color(style::line_border())
                .child(
                    style::quiet_scroll_x()
                        .flex_row()
                        .items_center()
                        .gap(px(space::XS))
                        .w_full()
                        .h(px(dimension::GIT_FIELD_HEIGHT))
                        .child(
                            labels::branch_filter_chip(
                                move || {
                                    let title = tr(copy, MessageId::GitGraphAllBranches);
                                    let count = branches.with(Vec::len);
                                    if count > 0 {
                                        format!("{title} ({count})")
                                    } else {
                                        title
                                    }
                                },
                                || ColorRole::Accent,
                                move || branch.get().is_none(),
                            )
                            .on_press({
                                let pane = pane.clone();
                                move || {
                                    pane.update(|pane| pane.graph_filter.branch = None);
                                }
                            }),
                        )
                        .child(each(
                            move || branches.get(),
                            |(reference, _)| reference.clone(),
                            move |entry, _| {
                                let entry_ref = entry;
                                let tip = computed(move || entry_ref.get());
                                let role = computed(move || labels::branch_role(&tip.get().0));
                                let chosen = computed(move || {
                                    let reference = tip.get().0;
                                    branch.with(|current| {
                                        current.as_deref() == Some(reference.as_str())
                                    })
                                });
                                labels::branch_filter_chip(
                                    move || tip.get().1.clone(),
                                    move || role.get(),
                                    move || chosen.get(),
                                )
                                .on_press({
                                    let pane = pane.clone();
                                    move || {
                                        let reference = tip.get().0.clone();
                                        pane.update(|pane| {
                                            pane.graph_filter.branch = Some(reference.clone());
                                        });
                                    }
                                })
                            },
                        )),
                ),
        )
        .child(
            view()
                .relative()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .focusable(true)
                        .element_ref(&graph_focus)
                        .child(when(
                            move || table.get(),
                            move || graph_columns(columns, copy),
                        ))
                        .accessibility_description(move || {
                            SharedString::from(tr(copy, MessageId::GitTileGraph))
                        })
                        .capture_keys(nsh_core::keyboard::KeyCapture::keys({
                            use nsh_core::keymap::{Key, Keystroke, Modifiers};
                            [Key::Up, Key::Down, Key::Enter].map(|key| Keystroke {
                                key,
                                modifiers: Modifiers::default(),
                            })
                        }))
                        .on_key_down(move |event: &nsh_core::keyboard::KeyEvent| {
                            if !event.default_prevented {
                                return;
                            }
                            if event.key.as_ref() == "Enter" {
                                if let Some(target) = preview.get_untracked() {
                                    show_key(target);
                                }
                                return;
                            }
                            if !matches!(event.key.as_ref(), "ArrowDown" | "ArrowUp") {
                                return;
                            }
                            let target = rows.with_untracked(|rows| {
                                let current = preview
                                    .get_untracked()
                                    .and_then(|target| rows.iter().position(|(_, t)| t == &target));
                                let last = rows.len().checked_sub(1)?;
                                let index = match (event.key.as_ref(), current) {
                                    ("ArrowDown", Some(index)) => index.saturating_add(1).min(last),
                                    ("ArrowUp", Some(index)) => index.saturating_sub(1),
                                    _ => 0,
                                };
                                Some((index, rows.get(index)?.1.clone()))
                            });
                            if let Some((index, target)) = target {
                                selected.set(Some(target));
                                scroll.scroll_to_offset(px(index as f32 * ROW), false);
                            }
                        })
                        .child(when(
                            move || loading_empty.get(),
                            move || {
                                octarium_ui_kit::surface::loading_state(move || {
                                    tr(copy, MessageId::GitLoading)
                                })
                            },
                        ))
                        .child(
                            view()
                                .flex_col()
                                .flex_1()
                                .min_h(px(0.0))
                                .style_when(move || loading_empty.get(), |s| s.hidden())
                                .child(list),
                        ),
                ),
        )
}

fn graph_cell(label: impl Fn() -> String + 'static, width: impl Fn() -> f32 + 'static) -> Text {
    text(label)
        .w(move || px(width()))
        .flex_none()
        .truncate()
        .modern_secondary()
        .tabular_nums()
}

fn graph_columns(columns: Memo<GraphColumns>, copy: GitCopy) -> impl IntoElement {
    let label = move |id| move || tr(copy, id);
    view()
        .h(px(dimension::COMPACT_CONTROL_HEIGHT))
        .flex_none()
        .flex_row()
        .items_center()
        .px(px(space::XS))
        .gap(px(space::SM))
        .border_b(px(dimension::BORDER))
        .border_color(style::line_border())
        .child(graph_cell(label(MessageId::GitGraphLanes), move || {
            columns.get().rail
        }))
        .child(
            text(label(MessageId::GitGraphSubject))
                .modern_secondary()
                .flex_1()
                .min_w(px(0.0))
                .truncate(),
        )
        .child(graph_cell(label(MessageId::GitGraphAuthor), move || {
            columns.get().author
        }))
        .child(graph_cell(label(MessageId::GitGraphTime), move || columns.get().time).text_right())
        .child(graph_cell(label(MessageId::GitGraphSha), move || columns.get().sha).text_right())
}

/// A branch label that rides a commit row, with its stable identity colour.
#[derive(Clone, PartialEq, Eq)]
struct RefTip {
    label: String,
    role: ColorRole,
}

fn graph_subject(
    entry: ReadSignal<(Rc<LaneRow>, GitCommitTarget)>,
    tips: Memo<std::collections::HashMap<String, Vec<RefTip>>>,
) -> impl IntoElement {
    let refs = computed(move || {
        tips.with(|tips| {
            tips.get(&entry.get().1.commit.oid)
                .cloned()
                .unwrap_or_default()
        })
    });
    view()
        .flex_row()
        .items_center()
        .gap(px(space::XS))
        .flex_1()
        .min_w(px(0.0))
        .child(each(
            move || refs.get(),
            |tip| tip.label.clone(),
            move |tip, _| {
                labels::branch_chip(move || tip.get().label.clone(), move || tip.get().role)
            },
        ))
        .child(
            text(move || entry.get().1.commit.subject)
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_color(style::color(ColorRole::Body)),
        )
}

fn graph_action(filter: GitGraphFilter, cursor: Option<GitGraphCursor>) -> GitAction {
    GitAction::Graph(GitGraphQuery {
        filter,
        cursor,
        topology: false,
        limit: 100,
    })
}

fn branch_name(full_ref: &str) -> String {
    full_ref
        .strip_prefix("refs/heads/")
        .or_else(|| full_ref.strip_prefix("refs/remotes/"))
        .unwrap_or(full_ref)
        .to_owned()
}

fn paint(row: &LaneRow, merge: bool, head: bool, step: f32) -> Painter {
    let x = |lane: usize| LANES_INSET + (lane.min(MAX_LANES - 1) as f32 + 0.5) * step;
    let center = ROW / 2.0;
    let ink = |index| {
        let color: AdaptiveColor = style::color(style::git_lane(index)).into();
        if dark() { color.dark } else { color.light }
    };
    let mut p = Painter::new().line_width(1.7);
    for &(lane, color) in &row.rails {
        p = p
            .stroke_color(ink(color))
            .begin_path()
            .move_to(x(lane), 0.)
            .line_to(x(lane), ROW)
            .stroke();
    }
    let origin = x(row.lane);
    if row.incoming {
        p = p
            .stroke_color(ink(row.color))
            .begin_path()
            .move_to(origin, 0.)
            .line_to(origin, center)
            .stroke();
    }
    for &(lane, color) in &row.parents {
        let dest = x(lane);
        p = p
            .stroke_color(ink(color))
            .begin_path()
            .move_to(origin, center);
        p = if lane == row.lane {
            p.line_to(dest, ROW)
        } else {
            p.bezier_curve_to(
                Point::new(px(origin), px(center + 8.)),
                Point::new(px(dest), px(ROW - 8.)),
                Point::new(px(dest), px(ROW)),
            )
        }
        .stroke();
    }
    let node = |p: Painter, radius| {
        p.begin_path()
            .arc(origin, center, radius, 0., std::f32::consts::TAU)
    };
    // Mask the underlying edge so merge nodes read as hollow rings.
    let background: AdaptiveColor = style::color(ColorRole::Pane).into();
    let fill = if merge {
        if dark() {
            background.dark
        } else {
            background.light
        }
    } else {
        ink(row.color)
    };
    p = node(p.fill_color(fill), 3.1).fill();
    if merge || head {
        p = node(p.stroke_color(ink(row.color)), if head { 4.6 } else { 3.1 }).stroke();
    }
    p
}
