//! Commit log view: optional branch rail, filter toolbar, graph list and
//! columnar table. Selection only changes the inspector; opening the preview is
//! a separate explicit action (double click, Enter or clicking a file).

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::Duration,
};

use nsh_base::{SelectItem, SelectValue};
use nsh_core::{
    element::{Painter, PressEvent, canvas},
    prelude::*,
};
use octarium_api::git::{
    GitBranch, GitCommit, GitCommitTarget, GitGraphCursor, GitGraphFilter, GitGraphPage,
    GitIdentity, GitObservation, GitPath,
};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    badge,
    button::{ButtonSize, ButtonTone, button},
    design::dimension,
    style::{self, ColorRole, ModernStyled, shape, space, typography, weight},
};

use super::super::{git_field_frame, git_field_icon, git_search_field, head, labels, tr};
use super::{TileContext, graph_query, icon_action};
use crate::{
    graph::{LaneRow, compute_graph_layout},
    pane::GitPaneView,
    reader::GitView,
};

const ROW: f32 = 40.0;
const LANE_STEP: f32 = 13.0;
const LANES_INSET: f32 = 10.0;
const GRAPH_TABLE_AT: f32 = 620.0;
const MAX_LANES: usize = 16;
const RAIL_WIDTH: f32 = 220.0;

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

#[derive(Clone, PartialEq, Eq)]
struct LogRow {
    rail: Rc<LaneRow>,
    target: GitCommitTarget,
}

#[derive(Clone, PartialEq, Eq)]
struct RefTip {
    label: String,
    role: ColorRole,
}

#[derive(Clone, PartialEq, Eq)]
enum RailRow {
    All {
        selected: bool,
    },
    Header {
        key: String,
        label: String,
        count: usize,
        expanded: bool,
    },
    Branch {
        branch: GitBranch,
        current: bool,
        selected: bool,
    },
}

fn target_from_page(page: &GitObservation<GitGraphPage>, commit: GitCommit) -> GitCommitTarget {
    GitCommitTarget {
        service: page.service.clone(),
        workspace: page.workspace.clone(),
        repository: page.repository.clone(),
        commit,
        range_base: None,
    }
}

fn branch_name(full_ref: &str) -> String {
    full_ref
        .strip_prefix("refs/heads/")
        .or_else(|| full_ref.strip_prefix("refs/remotes/"))
        .unwrap_or(full_ref)
        .to_owned()
}

fn filter_is_active(filter: &GitGraphFilter) -> bool {
    filter.branch.is_some() || filter.search.is_some() || filter.first_parent
}

fn head_branch_of(model: &GitView) -> Option<String> {
    head::head_of(model).and_then(|head| head.branch.clone())
}

pub(super) fn graph_view(ctx: TileContext, narrow: Memo<bool>, wide: Memo<bool>) -> AnyElement {
    let pane = ctx.pane.clone();
    let rail_overlay = signal(false);
    let rail_shown = computed({
        let pane = pane.clone();
        move || {
            if wide.get() {
                !pane.state().branch_rail_collapsed
            } else {
                rail_overlay.get()
            }
        }
    });
    let preview_open = computed({
        let pane = pane.clone();
        move || pane.state().preview_open
    });
    let has_selection = computed({
        let pane = pane.clone();
        move || pane.state().selected.is_some()
    });
    let inspector_open = computed({
        let pane = pane.clone();
        move || pane.state().inspector_open
    });
    let inspector_collapsed = computed({
        let pane = pane.clone();
        move || pane.state().inspector_collapsed
    });
    let narrow_diff = computed(move || narrow.get() && preview_open.get());
    let preview_maximized = computed({
        let pane = pane.clone();
        move || pane.state().preview_maximized
    });
    let narrow_inspector = computed(move || {
        narrow.get() && inspector_open.get() && has_selection.get() && !preview_open.get()
    });
    let inspector_wide =
        computed(move || !narrow.get() && has_selection.get() && !inspector_collapsed.get());
    let show_inspector = computed(move || narrow_inspector.get() || inspector_wide.get());
    let center_hidden = computed(move || narrow_inspector.get());
    let log_hidden = computed(move || {
        narrow_inspector.get()
            || narrow_diff.get()
            || (preview_open.get() && preview_maximized.get())
    });

    let close_overlay: Rc<dyn Fn()> = { Rc::new(move || rail_overlay.set(false)) };
    let rail = branch_rail(ctx.clone(), close_overlay);

    let rail_wrapper = view()
        .flex_col()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .bg(style::wash_surface())
        .style_when(
            move || wide.get(),
            |s| {
                s.flex_none()
                    .w(px(RAIL_WIDTH))
                    .border_r(px(dimension::BORDER))
                    .border_color(style::line_border())
            },
        )
        .style_when(
            move || !wide.get(),
            |s| {
                s.absolute()
                    .left(px(0.0))
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .w(px(RAIL_WIDTH))
                    .z_index(8)
                    .border_r(px(dimension::BORDER))
                    .border_color(style::line_border())
                    .shadow(style::canvas_shadows())
            },
        )
        .style_when(move || !rail_shown.get(), |s| s.hidden())
        .child(rail);

    let log_column = log_column(ctx.clone(), narrow, wide, rail_overlay, rail_shown);
    let preview = super::diff::preview(ctx.clone(), narrow);
    let inspector = super::inspector::panel(ctx, narrow);

    view()
        .relative()
        .flex_row()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .style_when(move || narrow.get(), |s| s.flex_col())
        .child(rail_wrapper)
        .child(
            view()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .style_when(move || center_hidden.get(), |s| s.hidden())
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .min_w(px(0.0))
                        .style_when(move || log_hidden.get(), |s| s.hidden())
                        .child(log_column),
                )
                .child(preview),
        )
        .child(
            view()
                .flex_col()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .style_when(move || !show_inspector.get(), |s| s.hidden())
                .style_when(move || narrow.get(), |s| s.flex_1())
                .style_when(
                    move || !narrow.get(),
                    |s| {
                        s.flex_none()
                            .w(px(320.0))
                            .border_l(px(dimension::BORDER))
                            .border_color(style::line_border())
                    },
                )
                .child(inspector),
        )
        .into_element()
}

fn log_column(
    ctx: TileContext,
    narrow: Memo<bool>,
    wide: Memo<bool>,
    rail_overlay: Signal<bool>,
    rail_shown: Memo<bool>,
) -> AnyElement {
    let pane = ctx.pane.clone();
    let model = ctx.model;
    let copy = ctx.copy;
    let read = ctx.read.clone();
    let has_selection = computed({
        let pane = pane.clone();
        move || pane.state().selected.is_some()
    });
    let in_graph_view = computed({
        let pane = pane.clone();
        move || pane.state().view == GitPaneView::Graph
    });
    let desired_filter = ctx.desired_filter;
    let reload = ctx.reload;
    let blocked = ctx.blocked;
    let width = signal(0.0_f32);
    let table = computed(move || width.get() >= GRAPH_TABLE_AT);
    let accepted_filter =
        computed(move || model.with(|m| m.graph_filter.clone().unwrap_or_default()));
    let graph_page = computed(move || model.with(|m| m.graph.clone()));

    let rows = computed(move || -> Vec<LogRow> {
        let Some(page) = graph_page.get() else {
            return Vec::new();
        };
        let accepted = accepted_filter.get();
        let commits = &page.value.commits;
        let mut layout_input = commits.clone();
        if accepted.search.is_some() {
            let visible = commits
                .iter()
                .map(|commit| commit.oid.as_str())
                .collect::<std::collections::HashSet<_>>();
            for commit in &mut layout_input {
                if accepted.first_parent {
                    commit.parents.truncate(1);
                }
                commit.parents.retain(|oid| visible.contains(oid.as_str()));
            }
        }
        compute_graph_layout(&layout_input, accepted.first_parent)
            .into_iter()
            .zip(commits.iter().cloned())
            .map(|(rail, commit)| LogRow {
                rail: Rc::new(rail),
                target: target_from_page(&page, commit),
            })
            .collect()
    });

    let branch_tips = computed(move || {
        let mut tips = std::collections::HashMap::<String, Vec<RefTip>>::new();
        let snapshot = model.with(|m| m.clone());
        let head_facts = head::head_of(&snapshot);
        let head_branch = head_facts.and_then(|head| head.branch.clone());
        let head_oid = head_facts.and_then(|head| head.oid.clone());
        if let Some(oid) = head_oid.clone() {
            let label = tr(copy, MessageId::GitHeadTag);
            tips.insert(
                oid,
                vec![RefTip {
                    label: head_branch
                        .as_ref()
                        .map_or_else(|| label.clone(), |branch| format!("{label} → {branch}")),
                    role: ColorRole::Accent,
                }],
            );
        }
        if let Some(page) = snapshot.graph.as_ref() {
            for branch in &page.value.branches {
                if Some(&branch.oid) == head_oid.as_ref()
                    && branch.reference.strip_prefix("refs/heads/") == head_branch.as_deref()
                    && head_branch.is_some()
                {
                    continue;
                }
                let entries = tips.entry(branch.oid.clone()).or_default();
                if entries.len() < 3 {
                    entries.push(RefTip {
                        label: branch_name(&branch.reference),
                        role: labels::branch_role(&branch.reference),
                    });
                }
            }
        }
        tips
    });

    let columns = computed(move || {
        rows.with(|rows| {
            let lanes = rows
                .iter()
                .flat_map(|row| {
                    std::iter::once(row.rail.lane).chain(
                        row.rail
                            .rails
                            .iter()
                            .chain(&row.rail.parents)
                            .map(|entry| entry.0),
                    )
                })
                .max()
                .unwrap_or(0);
            GraphColumns::fit(width.get(), lanes.saturating_add(1))
        })
    });

    let can_page = computed(move || {
        !model.with(|m| m.loading)
            && model.with(|m| {
                m.graph.as_ref().is_some_and(|page| {
                    page.value.next.is_some()
                        && m.graph_filter.as_ref() == Some(&desired_filter.get())
                })
            })
    });
    let asked = signal(None::<(u64, GitGraphCursor)>);
    let load_older = {
        let read = read.clone();
        move |automatic: bool| {
            if !can_page.get_untracked()
                || (automatic && model.with_untracked(|m| m.graph_error.is_some()))
            {
                return;
            }
            if let Some((revision, cursor)) = model.with_untracked(|m| {
                let page = m.graph.as_ref()?;
                Some((page.revision, page.value.next.clone()?))
            }) && (!automatic
                || asked.get_untracked().as_ref() != Some(&(revision, cursor.clone())))
            {
                asked.set(Some((revision, cursor.clone())));
                read(graph_query(desired_filter.get_untracked(), Some(cursor)));
            }
        }
    };
    let load_more_button = load_older.clone();
    let scroll_older = load_older.clone();

    let selected_oid = computed({
        let pane = pane.clone();
        move || pane.state().selected.map(|target| target.commit.oid)
    });
    let graph_focus = element_ref();
    let scroll = element_ref();

    let select_commit = {
        let pane = pane.clone();
        Rc::new(move |target: GitCommitTarget, open_preview: bool| {
            pane.select_commit(target);
            if open_preview {
                pane.update(|pane| {
                    pane.preview_open = true;
                    pane.inspector_open = true;
                });
            } else if narrow.get_untracked() {
                pane.update(|pane| pane.inspector_open = true);
            }
        })
    };
    let open_selected_preview = {
        let pane = pane.clone();
        Rc::new(move || {
            if pane.state().selected.is_some() {
                pane.update(|pane| {
                    pane.preview_open = true;
                    pane.inspector_open = true;
                });
            }
        })
    };
    let yield_keyboard = use_context::<octarium_ui_kit::occlusion::KeyboardYield>();

    let loading = computed(move || model.with(|m| m.loading));
    let loading_empty = computed(move || rows.with(Vec::is_empty) && loading.get());
    let empty_message = computed(move || -> Option<MessageId> {
        if !rows.with(Vec::is_empty) || loading.get() {
            return None;
        }
        let page = graph_page.get()?;
        if !page.value.commits.is_empty() {
            return None;
        }
        if filter_is_active(&desired_filter.get()) {
            Some(MessageId::GitNoMatchingCommits)
        } else {
            Some(MessageId::GitUnborn)
        }
    });

    let header = view()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(space::XS))
        .px(px(space::SM))
        .py(px(space::XS))
        .border_b(px(dimension::BORDER))
        .border_color(style::line_border())
        .child(
            icon_action("git-branch", copy, MessageId::GitBranches)
                .selected(move || rail_shown.get())
                .disabled(move || blocked.get())
                .disabled_style(|s| s.opacity(1.0))
                .on_press({
                    let pane = pane.clone();
                    move || {
                        if blocked.get_untracked() {
                            return;
                        }
                        if wide.get_untracked() {
                            pane.update(|pane| {
                                pane.branch_rail_collapsed = !pane.branch_rail_collapsed
                            });
                        } else {
                            rail_overlay.update(|open| *open = !*open);
                        }
                    }
                }),
        )
        .child(
            git_search_field(
                nsh_base::input()
                    .focus(|s| s.border_color(style::color(ColorRole::Focus)))
                    .label(move || tr(copy, MessageId::GitGraphSearch))
                    .placeholder(move || tr(copy, MessageId::GitGraphSearch))
                    .value({
                        let pane = pane.clone();
                        move || pane.state().graph_filter.search.clone().unwrap_or_default()
                    })
                    .on_focus(move || {
                        if let Some(yield_keyboard) = &yield_keyboard {
                            (yield_keyboard.0)();
                        }
                    })
                    .on_change({
                        let pane = pane.clone();
                        move |value: &str| {
                            let value = value[..value.floor_char_boundary(256)].to_owned();
                            pane.update(|pane| {
                                pane.graph_filter.search =
                                    Some(value.clone()).filter(|value| !value.is_empty());
                            });
                        }
                    }),
            )
            .flex_1()
            .min_w(px(0.0)),
        )
        .child(
            octarium_ui_kit::control::segmented_track()
                .flex_none()
                .gap(px(dimension::SEGMENTED_GROUP_GAP))
                .p(px(space::XXS))
                .child(
                    icon_action("git-branch", copy, MessageId::GitGraphAllParents)
                        .selected(move || !desired_filter.get().first_parent)
                        .style_when(
                            move || !desired_filter.get().first_parent,
                            |s| {
                                s.shadow(style::selected_row_shadows())
                                    .style_when(dark, |s| {
                                        s.shadow(style::selected_row_shadows_for(true))
                                    })
                            },
                        )
                        .disabled(move || blocked.get())
                        .disabled_style(|s| s.opacity(1.0))
                        .on_press({
                            let pane = pane.clone();
                            move || {
                                if !blocked.get_untracked() {
                                    pane.update(|pane| pane.graph_filter.first_parent = false);
                                }
                            }
                        }),
                )
                .child(
                    icon_action("list", copy, MessageId::GitTileLinear)
                        .selected(move || desired_filter.get().first_parent)
                        .style_when(
                            move || desired_filter.get().first_parent,
                            |s| {
                                s.shadow(style::selected_row_shadows())
                                    .style_when(dark, |s| {
                                        s.shadow(style::selected_row_shadows_for(true))
                                    })
                            },
                        )
                        .disabled(move || blocked.get())
                        .disabled_style(|s| s.opacity(1.0))
                        .on_press({
                            let pane = pane.clone();
                            move || {
                                if !blocked.get_untracked() {
                                    pane.update(|pane| pane.graph_filter.first_parent = true);
                                }
                            }
                        }),
                ),
        )
        .child(
            icon_action("panel-right", copy, MessageId::GitToggleInspector)
                .selected({
                    let pane = pane.clone();
                    move || !pane.state().inspector_collapsed
                })
                .style_when(move || narrow.get(), |s| s.hidden())
                .disabled(move || blocked.get() || !has_selection.get())
                .disabled_style(|s| s.opacity(1.0))
                .on_press({
                    let pane = pane.clone();
                    move || {
                        if !blocked.get_untracked() {
                            pane.update(|pane| {
                                pane.inspector_collapsed = !pane.inspector_collapsed
                            });
                        }
                    }
                }),
        )
        .child(when(
            move || in_graph_view.get(),
            move || {
                icon_action("refresh-cw", copy, MessageId::GitRefresh)
                    .disabled(move || blocked.get())
                    .disabled_style(|s| s.opacity(1.0))
                    .on_press(move || {
                        if !blocked.get_untracked() {
                            reload.update(|n| *n = n.wrapping_add(1));
                        }
                    })
            },
        ))
        .child(
            icon_action("chevron-down", copy, MessageId::GitGraphMore)
                .disabled(move || !can_page.get())
                .on_press(move || load_more_button(false)),
        );

    let select_commit_list = select_commit.clone();
    let list = list(
        move || rows.with(Vec::len),
        move |position| {
            let row = computed(move || rows.with(|rows| rows.get(position.index()).cloned()));
            let select_commit = select_commit_list.clone();
            view().min_w(px(0.0)).child(each(
                move || row.get().into_iter().collect::<Vec<_>>(),
                |row| (row.target.commit.oid.clone(), row.target.range_base.clone()),
                move |entry, _| {
                    let select_commit = select_commit.clone();
                    let selected_row = computed(move || {
                        selected_oid.get().as_deref()
                            == Some(entry.get().target.commit.oid.as_str())
                    });
                    let columns_now = columns;
                    view()
                        .h(px(ROW))
                        .w_full()
                        .min_w(px(0.0))
                        .px(px(space::XS))
                        .rounded(px(shape::CODE))
                        .style_when(move || table.get(), |s| s.rounded(px(0.0)))
                        .items_center()
                        .flex_row()
                        .hover(|s| s.bg(style::wash_surface()))
                        .optional_label(move || {
                            Some(
                                format!(
                                    "{} · {}",
                                    entry.get().target.commit.subject,
                                    head::short_oid(&entry.get().target.commit.oid)
                                )
                                .into(),
                            )
                        })
                        .style_when(
                            move || selected_row.get(),
                            |s| {
                                s.bg(style::color(ColorRole::SelectedRow))
                                    .border_color(style::selection_border())
                                    .shadow(style::selected_row_shadows())
                                    .style_when(dark, |s| {
                                        s.shadow(style::selected_row_shadows_for(true))
                                    })
                            },
                        )
                        .on_press({
                            let select_commit = select_commit.clone();
                            move |event: &PressEvent| {
                                let target = entry.get_untracked().target;
                                select_commit(target, event.clicks >= 2);
                                graph_focus.focus();
                            }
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
                                        let row = entry.get();
                                        paint(
                                            &row.rail,
                                            row.target.commit.parents.len() > 1,
                                            head::is_head(model, &row.target.commit.oid),
                                            columns_now.get().step,
                                        )
                                    })
                                    .w(move || px(columns_now.get().rail))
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
                                            move || entry.get().target.commit.author,
                                            move || columns_now.get().author,
                                        ))
                                        .child(
                                            graph_cell(
                                                move || {
                                                    head::commit_time(
                                                        copy,
                                                        entry.get().target.commit.committed_at,
                                                    )
                                                },
                                                move || columns_now.get().time,
                                            )
                                            .text_right(),
                                        )
                                        .child(
                                            graph_cell(
                                                move || {
                                                    head::short_oid(&entry.get().target.commit.oid)
                                                        .to_owned()
                                                },
                                                move || columns_now.get().sha,
                                            )
                                            .text_right()
                                            .style_when(
                                                move || selected_row.get(),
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
                                                    text(move || entry.get().target.commit.subject)
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .truncate(),
                                                )
                                                .child(
                                                    text(move || {
                                                        head::short_oid(
                                                            &entry.get().target.commit.oid,
                                                        )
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
                                                        let commit = &entry.get().target.commit;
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
                                                                        &entry
                                                                            .get()
                                                                            .target
                                                                            .commit
                                                                            .oid,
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
        scroll_older(true);
    })
    .keys(move || {
        rows.with(|rows| {
            rows.iter()
                .map(|row| (row.target.commit.oid.clone(), row.target.range_base.clone()))
                .collect::<Vec<_>>()
        })
    })
    .style_when(
        move || loading_empty.get() || empty_message.get().is_some(),
        |s| s.hidden(),
    )
    .flex_1()
    .min_h(px(0.0));

    let list_area = view()
        .relative()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .overflow_hidden()
        .child(when(
            move || table.get(),
            move || graph_columns(columns, copy),
        ))
        .child(
            view()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .overflow_hidden()
                .focusable(true)
                .element_ref(&graph_focus)
                .accessibility_description(move || {
                    SharedString::from(tr(copy, MessageId::GitViewLog))
                })
                .capture_keys(nsh_core::keyboard::KeyCapture::keys({
                    use nsh_core::keymap::{Key, Keystroke, Modifiers};
                    [Key::Up, Key::Down, Key::Enter, Key::Escape].map(|key| Keystroke {
                        key,
                        modifiers: Modifiers::default(),
                    })
                }))
                .on_key_down({
                    let select_commit = select_commit.clone();
                    let open_selected_preview = open_selected_preview.clone();
                    let pane_keys = pane.clone();
                    move |event: &nsh_core::keyboard::KeyEvent| {
                        if !event.default_prevented {
                            return;
                        }
                        if event.key.as_ref() == "Escape" {
                            pane_keys.update(|pane| {
                                if pane.preview_maximized {
                                    pane.preview_maximized = false;
                                } else if pane.preview_open {
                                    pane.preview_open = false;
                                } else if narrow.get_untracked() && pane.inspector_open {
                                    pane.inspector_open = false;
                                }
                            });
                            return;
                        }
                        if event.key.as_ref() == "Enter" {
                            open_selected_preview();
                            return;
                        }
                        if !matches!(event.key.as_ref(), "ArrowDown" | "ArrowUp") {
                            return;
                        }
                        let next = rows.with_untracked(|rows| {
                            let current = selected_oid.get_untracked().and_then(|oid| {
                                rows.iter().position(|row| row.target.commit.oid == oid)
                            });
                            let last = rows.len().checked_sub(1)?;
                            let index = match (event.key.as_ref(), current) {
                                ("ArrowDown", Some(index)) => index.saturating_add(1).min(last),
                                ("ArrowUp", Some(index)) => index.saturating_sub(1),
                                _ => 0,
                            };
                            Some((index, rows.get(index)?.target.clone()))
                        });
                        if let Some((index, target)) = next {
                            select_commit(target, false);
                            scroll.scroll_to_offset(px(index as f32 * ROW), false);
                        }
                    }
                })
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .style_when(move || loading_empty.get(), |s| s.hidden())
                        .child(list),
                ),
        )
        .child(when(
            move || loading_empty.get(),
            move || {
                octarium_ui_kit::surface::loading_state(move || tr(copy, MessageId::GitLoading))
            },
        ))
        .child(when(
            move || empty_message.get().is_some(),
            move || {
                view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .px(px(space::MD))
                    .py(px(space::LG))
                    .child(
                        text(move || {
                            empty_message
                                .get()
                                .map_or_else(String::new, |id| tr(copy, id))
                        })
                        .modern_secondary(),
                    )
            },
        ));

    view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .on_layout(move |frame: &Bounds<Points>| {
            let next = frame.size.width.0;
            if width.get_untracked() != next {
                width.set(next);
            }
        })
        .child(when(
            move || desired_filter.get().branch.is_some(),
            move || {
                let pane = pane.clone();
                view()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .h(px(dimension::COMPACT_CONTROL_HEIGHT))
                    .px(px(space::SM))
                    .gap(px(space::XS))
                    .border_b(px(dimension::BORDER))
                    .border_color(style::line_border())
                    .child(
                        labels::branch_filter_chip(
                            move || {
                                desired_filter
                                    .get()
                                    .branch
                                    .as_deref()
                                    .map(branch_name)
                                    .unwrap_or_default()
                            },
                            || ColorRole::Accent,
                            || true,
                        )
                        .on_press(move || {
                            pane.update(|pane| pane.graph_filter.branch = None);
                        }),
                    )
            },
        ))
        .child(header)
        .child(filter_row(ctx.pane.clone(), model, copy, desired_filter))
        .child(list_area)
        .into_element()
}

fn local_day_bounds(text: &str) -> Option<(i64, i64)> {
    let mut parts = text.trim().split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1970..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if day == 0 || day > days {
        return None;
    }
    #[cfg(unix)]
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = year - 1900;
        tm.tm_mon = month as i32 - 1;
        tm.tm_mday = day as i32;
        tm.tm_hour = 0;
        tm.tm_min = 0;
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        let start = libc::mktime(&mut tm);
        if start == -1 {
            return None;
        }
        tm.tm_mday += 1;
        tm.tm_isdst = -1;
        let end = libc::mktime(&mut tm);
        if end == -1 {
            return None;
        }
        Some((start as i64, end as i64))
    }
    #[cfg(not(unix))]
    {
        let _ = (year, month, day);
        None
    }
}

fn local_day_text(epoch: i64) -> String {
    #[cfg(unix)]
    unsafe {
        let value = epoch as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&value, &mut tm).is_null() {
            return String::new();
        }
        format!(
            "{:04}-{:02}-{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday
        )
    }
    #[cfg(not(unix))]
    {
        let _ = epoch;
        String::new()
    }
}

fn filter_row(
    pane: crate::pane::GitPaneBinding,
    model: Prop<GitView>,
    copy: super::super::GitCopy,
    filter: Memo<GitGraphFilter>,
) -> AnyElement {
    let initial = pane.state().graph_filter;
    let path_text = signal(
        initial
            .path
            .as_ref()
            .map(|path| {
                let mut text = String::from_utf8_lossy(path.as_bytes()).into_owned();
                if initial.path_directory {
                    text.push('/');
                }
                text
            })
            .unwrap_or_default(),
    );
    let from_text = signal(initial.since.map(local_day_text).unwrap_or_default());
    let to_text = signal(
        initial
            .until
            .map(|until| local_day_text(until.saturating_sub(1)))
            .unwrap_or_default(),
    );
    let path_revision = signal(0u64);
    let from_revision = signal(0u64);
    let to_revision = signal(0u64);
    effect({
        let pane = pane.clone();
        move || {
            let state = pane.state().graph_filter;
            let expected = state
                .path
                .as_ref()
                .map(|path| {
                    let mut text = String::from_utf8_lossy(path.as_bytes()).into_owned();
                    if state.path_directory {
                        text.push('/');
                    }
                    text
                })
                .unwrap_or_default();
            if path_text.get_untracked() != expected {
                path_text.set(expected);
            }
            let expected_from = state.since.map(local_day_text).unwrap_or_default();
            if from_text.get_untracked() != expected_from {
                from_text.set(expected_from);
            }
            let expected_to = state
                .until
                .map(|until| local_day_text(until.saturating_sub(1)))
                .unwrap_or_default();
            if to_text.get_untracked() != expected_to {
                to_text.set(expected_to);
            }
        }
    });
    let has_filters = computed(move || {
        let filter = filter.get();
        filter_is_active(&filter) || filter.has_structured_filters()
    });
    let author_value = computed(move || {
        filter
            .get()
            .author
            .map(|author| format!("{}\u{1}{}", author.name, author.email))
            .unwrap_or_default()
    });
    let author_label = computed(move || {
        filter
            .get()
            .author
            .map(|author| format!("{} · {}", author.name, author.email))
            .unwrap_or_else(|| tr(copy, MessageId::GitFilterAnyAuthor))
    });
    let tag_value = computed(move || filter.get().tag.unwrap_or_default());
    let tag_label = computed(move || {
        filter
            .get()
            .tag
            .map(|reference| {
                reference
                    .strip_prefix("refs/tags/")
                    .unwrap_or(&reference)
                    .to_owned()
            })
            .unwrap_or_else(|| tr(copy, MessageId::GitFilterAnyTag))
    });
    let author_select = style::menu_select(dimension::GIT_GRAPH_FILTER_POPUP)
        .align(Align::Start)
        .items(move || {
            let mut items = vec![SelectItem::new("", tr(copy, MessageId::GitFilterAnyAuthor))];
            model.with(|m| {
                if let Some(page) = &m.graph {
                    items.extend(page.value.authors.iter().map(|author| {
                        SelectItem::new(
                            format!("{}\u{1}{}", author.name, author.email),
                            format!("{} · {}", author.name, author.email),
                        )
                    }));
                }
            });
            items
        })
        .value(move || SelectValue::Controlled(Some(author_value.get().into())))
        .accessibility_label(move || Some(tr(copy, MessageId::GitFilterAuthor).into()))
        .on_change({
            let pane = pane.clone();
            move |value: &Option<SharedString>| {
                let next = value
                    .as_deref()
                    .filter(|value| !value.is_empty())
                    .and_then(|value| value.split_once('\u{1}'))
                    .map(|(name, email)| GitIdentity {
                        name: name.to_owned(),
                        email: email.to_owned(),
                    });
                pane.update(|pane| pane.graph_filter.author = next);
            }
        })
        .trigger(
            git_field_frame(
                view()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .min_w(px(0.0))
                    .gap(px(space::XXS)),
            )
            .h(px(dimension::GIT_FIELD_HEIGHT))
            .child(
                text(move || author_label.get())
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate(),
            )
            .child(git_field_icon("chevron-down")),
        );
    let tag_select = style::menu_select(dimension::GIT_GRAPH_FILTER_POPUP)
        .align(Align::Start)
        .items(move || {
            let mut items = vec![SelectItem::new("", tr(copy, MessageId::GitFilterAnyTag))];
            model.with(|m| {
                if let Some(page) = &m.graph {
                    for tag in &page.value.tags {
                        let label = tag
                            .reference
                            .strip_prefix("refs/tags/")
                            .unwrap_or(&tag.reference);
                        let mut item = SelectItem::new(tag.reference.clone(), label.to_owned());
                        if tag.target.is_none() {
                            item.disabled = true;
                        }
                        items.push(item);
                    }
                }
            });
            items
        })
        .value(move || SelectValue::Controlled(Some(tag_value.get().into())))
        .accessibility_label(move || Some(tr(copy, MessageId::GitFilterTag).into()))
        .on_change({
            let pane = pane.clone();
            move |value: &Option<SharedString>| {
                let next = value
                    .as_deref()
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned);
                pane.update(|pane| pane.graph_filter.tag = next);
            }
        })
        .trigger(
            git_field_frame(
                view()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .min_w(px(0.0))
                    .gap(px(space::XXS)),
            )
            .h(px(dimension::GIT_FIELD_HEIGHT))
            .child(
                text(move || tag_label.get())
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate(),
            )
            .child(git_field_icon("chevron-down")),
        );
    let path_input = git_search_field(
        nsh_base::input()
            .label(move || tr(copy, MessageId::GitFilterPath))
            .placeholder(move || tr(copy, MessageId::GitFilterPath))
            .value(move || path_text.get())
            .on_change({
                let pane = pane.clone();
                move |value: &str| {
                    let value = value[..value.floor_char_boundary(160)].to_owned();
                    path_text.set(value.clone());
                    let revision = path_revision.get_untracked().wrapping_add(1);
                    path_revision.set(revision);
                    let pane = pane.clone();
                    set_timeout(Duration::from_millis(250), move || {
                        if path_revision.try_get() == Some(revision) {
                            let directory = value.ends_with('/');
                            let trimmed = value.trim_end_matches('/');
                            let path = if trimmed.is_empty() {
                                None
                            } else {
                                GitPath::new(trimmed.as_bytes().to_vec()).ok()
                            };
                            pane.update(|pane| {
                                pane.graph_filter.path = path;
                                pane.graph_filter.path_directory = directory;
                            });
                        }
                    });
                }
            }),
    )
    .flex_1()
    .min_w(px(90.0));
    let date_input = |label: MessageId,
                      value: Signal<String>,
                      revision: Signal<u64>,
                      from: bool| {
        let pane = pane.clone();
        git_search_field(
            nsh_base::input()
                .label(move || tr(copy, label))
                .placeholder(move || tr(copy, label))
                .value(move || value.get())
                .on_change(move |text: &str| {
                    let text = text[..text.floor_char_boundary(32)].to_owned();
                    value.set(text.clone());
                    let next_rev = revision.get_untracked().wrapping_add(1);
                    revision.set(next_rev);
                    let pane = pane.clone();
                    set_timeout(Duration::from_millis(250), move || {
                        if revision.try_get() != Some(next_rev) {
                            return;
                        }
                        let trimmed = text.trim();
                        let bounds = if trimmed.is_empty() {
                            None
                        } else {
                            local_day_bounds(trimmed)
                        };
                        if !trimmed.is_empty() && bounds.is_none() {
                            return;
                        }
                        pane.update(|pane| match bounds {
                            Some((start, _end)) if from => pane.graph_filter.since = Some(start),
                            Some((_, end)) => pane.graph_filter.until = Some(end),
                            None if from => pane.graph_filter.since = None,
                            None => pane.graph_filter.until = None,
                        });
                    });
                }),
        )
        .w(px(104.0))
        .min_w(px(0.0))
    };
    let clear = when(move || has_filters.get(), {
        let pane = pane.clone();
        move || {
            let pane = pane.clone();
            octarium_ui_kit::button::button(
                octarium_ui_kit::button::ButtonTone::Ghost,
                octarium_ui_kit::button::ButtonSize::Compact,
            )
            .accessibility_label(move || Some(tr(copy, MessageId::GitFilterClear).into()))
            .on_press(move || {
                pane.update(|pane| pane.graph_filter = Default::default());
            })
            .child(text(move || tr(copy, MessageId::GitFilterClear)).truncate())
        }
    });
    style::quiet_scroll_x()
        .flex_none()
        .w_full()
        .border_b(px(dimension::BORDER))
        .border_color(style::line_border())
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::XS))
                .px(px(space::SM))
                .py(px(space::XS))
                .child(view().w(px(170.0)).flex_none().child(author_select))
                .child(view().w(px(140.0)).flex_none().child(tag_select))
                .child(path_input)
                .child(date_input(
                    MessageId::GitFilterDateFrom,
                    from_text,
                    from_revision,
                    true,
                ))
                .child(date_input(
                    MessageId::GitFilterDateTo,
                    to_text,
                    to_revision,
                    false,
                ))
                .child(clear),
        )
        .into_element()
}

fn graph_cell(label: impl Fn() -> String + 'static, width: impl Fn() -> f32 + 'static) -> Text {
    text(label)
        .w(move || px(width()))
        .flex_none()
        .truncate()
        .modern_secondary()
        .tabular_nums()
}

fn graph_columns(columns: Memo<GraphColumns>, copy: super::super::GitCopy) -> impl IntoElement {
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

fn graph_subject(
    entry: ReadSignal<LogRow>,
    tips: Memo<std::collections::HashMap<String, Vec<RefTip>>>,
) -> impl IntoElement {
    let refs = computed(move || {
        let oid = entry.get().target.commit.oid;
        tips.with(|tips| tips.get(&oid).cloned().unwrap_or_default())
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
            text(move || entry.get().target.commit.subject)
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_color(style::color(ColorRole::Body)),
        )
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

fn branch_rail(ctx: TileContext, close_overlay: Rc<dyn Fn()>) -> AnyElement {
    let model = ctx.model;
    let copy = ctx.copy;
    let pane = ctx.pane.clone();
    let workspace = pane.workspace().clone();
    let query = signal(String::new());
    let collapsed = signal(BTreeSet::<String>::new());
    let branches = computed(move || {
        model.with(|m| {
            let mut branches = if let Some(page) = &m.graph {
                page.value.branches.clone()
            } else if let Some(snapshot) = &m.snapshot {
                if snapshot.workspace == workspace
                    && m.scope
                        .as_ref()
                        .is_some_and(|scope| scope.workspace == workspace)
                {
                    snapshot.value.branches.clone()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            branches.sort_by(|a, b| a.reference.cmp(&b.reference));
            branches.dedup_by(|a, b| a.reference == b.reference);
            branches
        })
    });
    let head_branch = computed(move || model.with(head_branch_of));
    let active_branch = computed({
        let pane = pane.clone();
        move || pane.state().graph_filter.branch
    });
    let rail_rows = computed(move || -> Vec<RailRow> {
        let needle = query.get().to_lowercase();
        let collapsed_now = collapsed.get();
        let active = active_branch.get();
        let current_branch = head_branch.get();
        let all = branches.with(|branches| branches.clone());
        let matches = |branch: &GitBranch| {
            needle.is_empty()
                || branch_name(&branch.reference)
                    .to_lowercase()
                    .contains(&needle)
        };
        let mut rows = vec![RailRow::All {
            selected: active.is_none(),
        }];
        let local_key = "local".to_owned();
        let local_open = !collapsed_now.contains(&local_key);
        let local = all
            .iter()
            .filter(|branch| !branch.remote && matches(branch))
            .cloned()
            .collect::<Vec<_>>();
        if !local.is_empty() || needle.is_empty() {
            rows.push(RailRow::Header {
                key: local_key,
                label: tr(copy, MessageId::GitLocalBranch),
                count: local.len(),
                expanded: local_open,
            });
            if local_open {
                for branch in local {
                    let current = current_branch.as_deref() == Some(branch.reference.as_str());
                    let selected = active.as_deref() == Some(branch.reference.as_str());
                    rows.push(RailRow::Branch {
                        branch,
                        current,
                        selected,
                    });
                }
            }
        }
        let mut remotes: BTreeMap<String, Vec<GitBranch>> = BTreeMap::new();
        for branch in all
            .into_iter()
            .filter(|branch| branch.remote && matches(branch))
        {
            let remote = branch
                .reference
                .strip_prefix("refs/remotes/")
                .and_then(|rest| rest.split_once('/').map(|(remote, _)| remote.to_owned()))
                .unwrap_or_else(|| branch.reference.clone());
            remotes.entry(remote).or_default().push(branch);
        }
        for (remote, entries) in remotes {
            let key = format!("remote:{remote}");
            let open = !collapsed_now.contains(&key);
            let count = entries.len();
            rows.push(RailRow::Header {
                key,
                label: remote,
                count,
                expanded: open,
            });
            if open {
                for branch in entries {
                    let current = current_branch.as_deref() == Some(branch.reference.as_str());
                    let selected = active.as_deref() == Some(branch.reference.as_str());
                    rows.push(RailRow::Branch {
                        branch,
                        current,
                        selected,
                    });
                }
            }
        }
        rows
    });

    let rail_list = each(
        move || rail_rows.get(),
        |row| match row {
            RailRow::All { .. } => "all".to_owned(),
            RailRow::Header { key, .. } => format!("header:{key}"),
            RailRow::Branch { branch, .. } => format!("branch:{}", branch.reference),
        },
        {
            let pane = pane.clone();
            let close_overlay = close_overlay.clone();
            move |entry, _| {
                let pane = pane.clone();
                let close_overlay = close_overlay.clone();
                let is_header = move || matches!(entry.get(), RailRow::Header { .. });
                let is_branch = move || matches!(entry.get(), RailRow::Branch { .. });
                let selected = move || match entry.get() {
                    RailRow::All { selected } => selected,
                    RailRow::Branch { selected, .. } => selected,
                    RailRow::Header { .. } => false,
                };
                let expanded = move || match entry.get() {
                    RailRow::Header { expanded, .. } => Some(expanded),
                    _ => None,
                };
                let row = move || entry.get();
                let label = move || match row() {
                    RailRow::All { .. } => tr(copy, MessageId::GitGraphAllBranches),
                    RailRow::Header { label, .. } => label,
                    RailRow::Branch { branch, .. } => branch_name(&branch.reference),
                };
                let trailing = move || match row() {
                    RailRow::Header { count, .. } => Some(count.to_string()),
                    RailRow::Branch { current: true, .. } => Some("HEAD".to_owned()),
                    _ => None,
                };
                let accessibility = move || match row() {
                    RailRow::All { .. } => tr(copy, MessageId::GitGraphAllBranches),
                    RailRow::Header { label, count, .. } => format!("{label} ({count})"),
                    RailRow::Branch {
                        branch, current, ..
                    } => {
                        let label = branch_name(&branch.reference);
                        if current {
                            format!("{label} · {}", tr(copy, MessageId::GitCurrent))
                        } else {
                            label
                        }
                    }
                };
                let pressed = {
                    let pane = pane.clone();
                    let close_overlay = close_overlay.clone();
                    move || {
                        if pane.state().view != GitPaneView::Graph {
                            return;
                        }
                        match entry.get_untracked() {
                            RailRow::All { .. } => {
                                pane.update(|pane| pane.graph_filter.branch = None);
                                close_overlay();
                            }
                            RailRow::Header { key, .. } => {
                                collapsed.update(|set| {
                                    if !set.remove(&key) {
                                        set.insert(key);
                                    }
                                });
                            }
                            RailRow::Branch { branch, .. } => {
                                pane.update(|pane| {
                                    pane.graph_filter.branch = Some(branch.reference)
                                });
                                close_overlay();
                            }
                        }
                    }
                };
                button(ButtonTone::Ghost, ButtonSize::Compact)
                    .flex_row()
                    .items_center()
                    .justify_start()
                    .w_full()
                    .min_w(px(0.0))
                    .h(px(dimension::CONTROL_HEIGHT))
                    .px(px(space::XS))
                    .gap(px(space::XS))
                    .rounded(px(shape::CONTROL))
                    .selected(selected)
                    .selected_style(|s| s.bg(style::color(ColorRole::SelectedRow)))
                    .disabled_style(|s| s.opacity(1.0))
                    .accessibility_label(move || Some(accessibility().into()))
                    .accessibility_state(move || nsh_core::AccessibilityState {
                        selected: selected(),
                        expanded: expanded(),
                        ..nsh_core::AccessibilityState::default()
                    })
                    .on_press(pressed)
                    .child(when(is_header, move || {
                        entry.with(|row| match row {
                            RailRow::Header { .. } => view()
                                .flex_none()
                                .child(style::tree_disclosure_chevron({
                                    move || match entry.get() {
                                        RailRow::Header { expanded, .. } => expanded,
                                        _ => false,
                                    }
                                }))
                                .into_element(),
                            _ => view().into_element(),
                        })
                    }))
                    .child(when(is_branch, move || {
                        view()
                            .flex_none()
                            .child(badge::dot(move || match entry.get() {
                                RailRow::Branch { branch, .. } => {
                                    labels::branch_role(&branch.reference)
                                }
                                _ => ColorRole::Muted,
                            }))
                    }))
                    .child(when(
                        move || !is_header() && !is_branch(),
                        move || {
                            style::icon("git-branch")
                                .size(px(12.0))
                                .text_color(style::color(ColorRole::Muted))
                                .flex_none()
                        },
                    ))
                    .child(
                        text(label)
                            .modern_type(typography::SECONDARY)
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_color(move || {
                                style::color(if selected() {
                                    ColorRole::Link
                                } else if is_header() {
                                    ColorRole::Muted
                                } else {
                                    ColorRole::Body
                                })
                            }),
                    )
                    .child(when(
                        move || trailing().is_some(),
                        move || {
                            text(move || trailing().unwrap_or_default())
                                .modern_type(typography::SECONDARY)
                                .tabular_nums()
                                .flex_none()
                                .text_color(move || {
                                    style::color(if selected() {
                                        ColorRole::Link
                                    } else {
                                        ColorRole::Quiet
                                    })
                                })
                        },
                    ))
                    .into_element()
            }
        },
    );

    view()
        .test_id("git-branch-rail")
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .h_full()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::XS))
                .px(px(space::SM))
                .py(px(space::XS))
                .child(
                    text(move || tr(copy, MessageId::GitBranches))
                        .modern_type(typography::SECONDARY)
                        .font_weight(weight::EMPHASIS)
                        .text_color(style::color(ColorRole::Body))
                        .flex_1()
                        .truncate(),
                ),
        )
        .child(
            view().px(px(space::SM)).pb(px(space::XS)).child(
                git_search_field(
                    nsh_base::input()
                        .label(move || tr(copy, MessageId::GitBranches))
                        .placeholder(move || tr(copy, MessageId::GitBranches))
                        .value(move || query.get())
                        .on_change(move |value: &str| {
                            query.set(value[..value.floor_char_boundary(128)].to_owned());
                        }),
                )
                .w_full(),
            ),
        )
        .child(
            style::quiet_scroll()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .px(px(space::XS))
                .pb(px(space::XS))
                .gap(px(1.0))
                .child(rail_list),
        )
        .into_element()
}
