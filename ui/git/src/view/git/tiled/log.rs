//! Commit log view: collapsible branch/tag sidebar, single-row toolbar with
//! inline filters, 4-column commit graph table, and ref pills. Selection
//! updates the inspector; double click, Enter or clicking a file opens diff.

use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use nsh_base::{PopoverEvent, SelectItem, SelectValue, popover};
use nsh_core::{
    element::{Painter, PressEvent, canvas},
    prelude::*,
};
use octarium_api::git::{
    GitBranch, GitCommit, GitCommitTarget, GitGraphCursor, GitGraphFilter, GitGraphPage,
    GitIdentity, GitObservation, GitPath, GitTag,
};
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::{
    badge,
    button::{ButtonSize, ButtonTone, button},
    design::dimension,
    style::{self, ColorRole, ModernStyled, shape, space, typography, weight},
};

use super::super::{git_search_field, head, labels, tr};
use super::{TileContext, graph_query, icon_action};
use crate::{
    graph::{LaneRow, compute_graph_layout},
    pane::GitPaneView,
    reader::GitView,
};

const ROW: f32 = 34.0;
const LANE_STEP: f32 = 13.0;
const LANES_INSET: f32 = 10.0;
const GRAPH_TABLE_AT: f32 = 620.0;
const MAX_LANES: usize = 16;
const RAIL_WIDTH: f32 = 220.0;
const DAY_SECS: i64 = 86_400;

#[derive(Clone, Copy, PartialEq)]
struct GraphColumns {
    rail: f32,
    step: f32,
    author: f32,
    time: f32,
    hash: bool,
}

impl GraphColumns {
    fn fit(width: f32, lanes: usize) -> Self {
        let lanes = lanes.clamp(1, MAX_LANES) as f32;
        let roomy = ((width - GRAPH_TABLE_AT) / 180.0).clamp(0.0, 1.0);
        let ideal_rail = LANES_INSET + lanes * LANE_STEP;
        let rail = if width >= GRAPH_TABLE_AT {
            ideal_rail.clamp(60.0 + 26.0 * roomy, 108.0 + 52.0 * roomy)
        } else {
            ideal_rail.min((width * 0.28).max(LANES_INSET + LANE_STEP))
        };
        Self {
            rail,
            step: ((rail - LANES_INSET) / lanes).min(LANE_STEP),
            author: 108.0 + 18.0 * roomy,
            time: 78.0 + 16.0 * roomy,
            hash: width >= 820.,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct LogRow {
    rail: Rc<LaneRow>,
    target: GitCommitTarget,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RefKind {
    Local,
    Remote,
    Tag,
    Head,
}

impl RefKind {
    fn icon(self) -> &'static str {
        match self {
            Self::Local | Self::Head => "git-branch",
            Self::Remote => "cloud",
            Self::Tag => "tag",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct RefTip {
    label: String,
    role: ColorRole,
    kind: RefKind,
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
    Tag {
        tag: GitTag,
        selected: bool,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DatePreset {
    Today,
    Last7Days,
    Last30Days,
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

fn tag_name(full_ref: &str) -> String {
    full_ref
        .strip_prefix("refs/tags/")
        .unwrap_or(full_ref)
        .to_owned()
}

fn filter_is_active(filter: &GitGraphFilter) -> bool {
    filter.branch.is_some()
        || filter.search.is_some()
        || filter.first_parent
        || filter.has_structured_filters()
}

fn head_branch_of(model: &GitView) -> Option<String> {
    head::head_of(model).and_then(|head| head.branch.clone())
}

fn preset_bounds(preset: DatePreset) -> Option<(i64, i64)> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let today_str = local_day_text(now);
    let (_, today_end) = local_day_bounds(&today_str)?;
    let days_back = match preset {
        DatePreset::Today => 0,
        DatePreset::Last7Days => 6,
        DatePreset::Last30Days => 29,
    };
    let start_day = local_day_text(now - days_back * DAY_SECS);
    let (since, _) = local_day_bounds(&start_day)?;
    Some((since, today_end))
}

pub(super) fn workspace(ctx: TileContext, narrow: Memo<bool>, wide: Memo<bool>) -> AnyElement {
    use super::layout::{self, Edge};
    let pane = ctx.pane.clone();
    let copy = ctx.copy;
    let model = ctx.model;
    let tab = computed({
        let pane = pane.clone();
        move || pane.view()
    });
    let work = computed(move || tab.get() == GitPaneView::Worktree);
    let topology = computed(move || tab.get() == GitPaneView::Topology);
    let graph = computed(move || tab.get() == GitPaneView::Graph);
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
    let work_preview = computed({
        let pane = pane.clone();
        move || pane.state().files.worktree.is_some() && !pane.state().worktree_closed
    });
    let narrow_inspector = computed(move || {
        narrow.get()
            && if work.get() {
                !work_preview.get()
            } else {
                graph.get() && inspector_open.get() && has_selection.get() && !preview_open.get()
            }
    });
    let inspector_wide = computed(move || {
        !narrow.get() && (work.get() || has_selection.get()) && !inspector_collapsed.get()
    });
    let show_inspector = computed(move || narrow_inspector.get() || inspector_wide.get());
    let log_hidden = computed(move || {
        narrow_inspector.get()
            || narrow_diff.get()
            || (preview_open.get() && preview_maximized.get())
    });
    let size = layout::measure();
    let (right_width, right_grip) = layout::divider(&ctx, size, Edge::Files, inspector_wide, None);
    let docked = computed(move || wide.get() && rail_shown.get());
    let (left_width, left_grip) =
        layout::divider(&ctx, size, Edge::Branches, docked, Some(right_width));
    let center = layout::measure();
    let diff_split = computed(move || graph.get() && preview_open.get() && !log_hidden.get());
    let (diff_height, diff_grip) = layout::divider(&ctx, center, Edge::Diff, diff_split, None);

    let close_overlay: Rc<dyn Fn()> = { Rc::new(move || rail_overlay.set(false)) };
    let rail = branch_rail(ctx.clone(), close_overlay);

    let rail_wrapper = view()
        .test_id("git-branches")
        .overflow_hidden()
        .flex_col()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .bg(style::wash_surface())
        .style_when(
            move || wide.get(),
            |s| {
                s.flex_none()
                    .w(move || px(left_width.get()))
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
                    .bg(style::surface_fill(style::SurfaceRole::Popover))
                    .border_r(px(dimension::BORDER))
                    .border_color(style::line_border())
                    .shadow(style::popover_shadows())
                    .style_when(dark, |s| s.shadow(style::popover_shadows_for(true)))
            },
        )
        .style_when(move || !rail_shown.get(), |s| s.hidden())
        .child(rail);

    let log_column = log_column(ctx.clone(), narrow, wide, rail_overlay, rail_shown);
    let preview = when(move || graph.get(), {
        let ctx = ctx.clone();
        move || super::diff::preview(ctx.clone(), narrow, diff_height)
    });
    let inspector = super::inspector::panel(ctx.clone(), narrow);
    let (work_content, work_files) = super::worktree::panel(ctx.clone(), narrow);

    let stage = || {
        view()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
    };
    let left_toggle = pane.clone();
    let right_toggle = pane.clone();
    let footer = view()
        .flex_row()
        .items_center()
        .flex_none()
        .h(move || {
            if style::is_mobile_layout() {
                let bottom = if keyboard_height().0 > 0.0 {
                    0.0
                } else {
                    safe_area().bottom.0
                };
                px(36.0 + bottom)
            } else {
                px(30.)
            }
        })
        .pb(move || {
            if style::is_mobile_layout() && keyboard_height().0 <= 0.0 {
                safe_area().bottom
            } else {
                px(0.0)
            }
        })
        .px(px(space::SM))
        .gap(px(space::SM))
        .border_t(px(dimension::BORDER))
        .border_color(style::line_border())
        .bg(style::wash_surface())
        .child(
            text(move || model.with(|m| head_branch_of(m).unwrap_or_default()))
                .modern_secondary()
                .truncate(),
        )
        .child(
            view()
                .flex_none()
                .w(px(dimension::BORDER))
                .h(px(12.))
                .bg(style::line_border()),
        )
        .child(
            text(move || {
                model.with(|m| {
                    let (id, count) = if work.get() {
                        (
                            MessageId::GitLocalCount,
                            m.displayed_status().map_or(0, |s| s.paths.len()),
                        )
                    } else if topology.get() {
                        (
                            MessageId::GitHistoryCount,
                            m.timeline.as_ref().map_or(0, |p| p.value.commits.len()),
                        )
                    } else {
                        (
                            MessageId::GitHistoryCount,
                            m.graph.as_ref().map_or(0, |p| p.value.commits.len()),
                        )
                    };
                    super::super::count(copy, id, count)
                })
            })
            .modern_secondary()
            .truncate()
            .flex_1(),
        )
        .child(when(
            move || graph.get() && !narrow.get(),
            move || {
                text(move || tr(copy, MessageId::GitHistoryKeys))
                    .modern_secondary()
                    .truncate()
            },
        ))
        .child(
            icon_action("panel-left", copy, MessageId::GitBranches).on_press(move || {
                if wide.get_untracked() {
                    left_toggle.update(|p| p.branch_rail_collapsed = !p.branch_rail_collapsed)
                } else {
                    rail_overlay.update(|open| *open = !*open)
                }
            }),
        )
        .child(
            icon_action("panel-right", copy, MessageId::GitToggleInspector)
                .style_when(move || narrow.get(), |s| s.hidden())
                .on_press(move || {
                    right_toggle.update(|p| p.inspector_collapsed = !p.inspector_collapsed)
                }),
        );
    stage()
        .child(
            view()
                .relative()
                .flex_row()
                .flex_1()
                .min_w(px(0.))
                .min_h(px(0.))
                .on_layout(layout::record(size))
                .child(rail_wrapper)
                .child(
                    stage()
                        .style_when(move || narrow_inspector.get(), |s| s.hidden())
                        .child(
                            stage()
                                .relative()
                                .on_layout(layout::record(center))
                                .style_when(move || work.get(), |s| s.hidden())
                                .child(
                                    stage()
                                        .style_when(
                                            move || graph.get() && log_hidden.get(),
                                            |s| s.hidden(),
                                        )
                                        .child(log_column),
                                )
                                .child(preview)
                                .child(diff_grip),
                        )
                        .child(
                            stage()
                                .style_when(move || !work.get(), |s| s.hidden())
                                .child(work_content),
                        ),
                )
                .child(
                    view()
                        .flex_col()
                        .min_h(px(0.))
                        .min_w(px(0.))
                        .overflow_hidden()
                        .style_when(move || !show_inspector.get(), |s| s.hidden())
                        .style_when(move || narrow.get(), |s| s.flex_1())
                        .style_when(
                            move || !narrow.get(),
                            |s| {
                                s.flex_none()
                                    .w(move || px(right_width.get()))
                                    .border_l(px(dimension::BORDER))
                                    .border_color(style::line_border())
                            },
                        )
                        .child(
                            stage()
                                .style_when(move || work.get(), |s| s.hidden())
                                .child(inspector),
                        )
                        .child(
                            stage()
                                .style_when(move || !work.get(), |s| s.hidden())
                                .child(work_files),
                        ),
                )
                .child(left_grip)
                .child(right_grip),
        )
        .child(footer)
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
            tips.insert(
                oid,
                vec![RefTip {
                    label: head_branch
                        .clone()
                        .unwrap_or_else(|| tr(copy, MessageId::GitHeadTag)),
                    role: ColorRole::Accent,
                    kind: RefKind::Head,
                }],
            );
        }
        if let Some(page) = snapshot.graph.as_ref() {
            for branch in &page.value.branches {
                if Some(&branch.oid) == head_oid.as_ref()
                    && !branch.remote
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
                        kind: if branch.remote {
                            RefKind::Remote
                        } else {
                            RefKind::Local
                        },
                    });
                }
            }
            for tag in &page.value.tags {
                let Some(oid) = tag.target.as_ref() else {
                    continue;
                };
                let entries = tips.entry(oid.clone()).or_default();
                if entries.len() < 3 {
                    entries.push(RefTip {
                        label: tag_name(&tag.reference),
                        role: ColorRole::GitLaneAmber,
                        kind: RefKind::Tag,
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

    // The graph cursor only travels toward older commits. Newer rows remain
    // addressable by stable keys when the virtual list scrolls back up.
    let cursor = computed(move || {
        model.with(|m| {
            let page = m.graph.as_ref()?;
            (m.graph_filter.as_ref() == Some(&desired_filter.get()))
                .then_some((page.revision, page.value.next.clone()?))
        })
    });
    let pending = signal(None::<(u64, GitGraphCursor)>);
    let asked = signal(None::<(u64, GitGraphCursor)>);
    let failed =
        computed(move || cursor.get().is_some() && model.with(|m| m.graph_error.is_some()));
    let loading_page = computed(move || model.with(|m| m.loading));
    {
        let read = read.clone();
        effect(move || {
            let next = cursor.get();
            if asked.get_untracked() != next {
                asked.set(None);
            }
            let Some(request) = pending.get() else { return };
            if Some(&request) != next.as_ref() || !in_graph_view.get() || failed.get() {
                pending.set(None);
                return;
            }
            if loading_page.get() {
                return;
            }
            pending.set(None);
            if asked.get_untracked().as_ref() != Some(&request) {
                asked.set(Some(request.clone()));
                read(graph_query(desired_filter.get_untracked(), Some(request.1)));
            }
        });
    }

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

    let header = single_row_toolbar(
        pane.clone(),
        model,
        copy,
        desired_filter,
        rail_shown,
        wide,
        rail_overlay,
        in_graph_view,
        narrow,
        has_selection,
        blocked,
        reload,
        yield_keyboard,
    );

    let select_commit_list = select_commit.clone();
    let commit_list = list(
        move || rows.with(Vec::len),
        move |position| {
            let row = computed(move || rows.with(|rows| rows.get(position.index()).cloned()));
            let select_commit = select_commit_list.clone();
            view().flex_col().w_full().min_w(px(0.0)).child(each(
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
                            |s| s.bg(style::color(ColorRole::Selection)),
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
                                        let selected = selected_oid.get().as_deref()
                                            == Some(row.target.commit.oid.as_str());
                                        paint(
                                            &row.rail,
                                            row.target.commit.parents.len() > 1,
                                            head::is_head(model, &row.target.commit.oid),
                                            selected,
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
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .flex_none()
                                                .gap(px(space::XS))
                                                .w(move || px(columns_now.get().author))
                                                .min_w(px(0.0))
                                                .child(badge::initials_avatar(
                                                    move || entry.get().target.commit.author,
                                                    19.0,
                                                ))
                                                .child(
                                                    text(move || entry.get().target.commit.author)
                                                        .flex_1()
                                                        .min_w(px(0.0))
                                                        .truncate()
                                                        .modern_type(typography::TAB)
                                                        .text_color(move || {
                                                            style::color(if selected_row.get() {
                                                                ColorRole::Text
                                                            } else {
                                                                ColorRole::Body
                                                            })
                                                        }),
                                                ),
                                        )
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
                                            .text_right()
                                            .pr(px(space::SM))
                                            .style_when(
                                                move || selected_row.get(),
                                                |s| s.text_color(style::color(ColorRole::Text)),
                                            ),
                                        )
                                        .child(when(
                                            move || columns_now.get().hash,
                                            move || {
                                                graph_cell(
                                                    move || {
                                                        head::short_oid(
                                                            &entry.get().target.commit.oid,
                                                        )
                                                    },
                                                    || 72.,
                                                )
                                                .text_right()
                                            },
                                        )),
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
                                                        .truncate()
                                                        .modern_type(typography::TAB)
                                                        .text_color(style::color(ColorRole::Text)),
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
                                                                labels::ref_pill(
                                                                    tip.get().kind.icon(),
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
        pending.set(cursor.get_untracked());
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
                        .child(commit_list)
                        .child(when(move || failed.get(), {
                            let read = read.clone();
                            move || {
                                let read = read.clone();
                                button(ButtonTone::Ghost, ButtonSize::Compact)
                                    .disabled(move || loading_page.get())
                                    .accessibility_label(move || {
                                        Some(tr(copy, MessageId::GitRetryPage).into())
                                    })
                                    .on_press(move || {
                                        if let Some((_, next)) = cursor.get_untracked() {
                                            read(graph_query(
                                                desired_filter.get_untracked(),
                                                Some(next),
                                            ));
                                        }
                                    })
                                    .child(text(move || tr(copy, MessageId::GitRetryPage)))
                            }
                        })),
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
        .child(
            view()
                .style_when(move || !in_graph_view.get(), |s| s.hidden())
                .child(header),
        )
        .child(list_area.style_when(move || !in_graph_view.get(), |s| s.hidden()))
        .child(super::topology::panel(
            model,
            ctx.composing,
            ctx.scoped,
            computed(move || pane.view() == GitPaneView::Topology),
            wide,
            ctx.controls,
            ctx.pane,
            ctx.read,
            copy,
            ctx.reload,
        ))
        .into_element()
}

#[allow(clippy::too_many_arguments)]
fn single_row_toolbar(
    pane: crate::pane::GitPaneBinding,
    model: Prop<GitView>,
    copy: super::super::GitCopy,
    filter: Memo<GitGraphFilter>,
    rail_shown: Memo<bool>,
    wide: Memo<bool>,
    rail_overlay: Signal<bool>,
    in_graph_view: Memo<bool>,
    narrow: Memo<bool>,
    has_selection: Memo<bool>,
    blocked: Memo<bool>,
    reload: Signal<u64>,
    yield_keyboard: Option<octarium_ui_kit::occlusion::KeyboardYield>,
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

    let has_clearable_filters = computed(move || {
        let f = filter.get();
        f.branch.is_some() || f.search.is_some() || f.has_structured_filters()
    });

    let search_has_text = computed({
        let pane = pane.clone();
        move || {
            pane.state()
                .graph_filter
                .search
                .as_ref()
                .is_some_and(|s| !s.is_empty())
        }
    });

    let search_box = view()
        .flex_row()
        .items_center()
        .flex_1()
        .min_w(px(110.0))
        .h(px(30.0))
        .px(px(space::SM))
        .gap(px(space::XS))
        .bg(style::color(ColorRole::Inset))
        .rounded(px(shape::CONTROL))
        .border(px(dimension::BORDER))
        .border_color(style::line_border())
        .focus_within(|s| s.border_color(style::color(ColorRole::Focus)))
        .child(
            style::icon("search")
                .size(px(14.0))
                .flex_none()
                .text_color(style::color(ColorRole::Muted))
                .accessibility_elements_hidden(true),
        )
        .child(
            nsh_base::input()
                .flex_1()
                .min_w(px(0.0))
                .p(px(0.0))
                .bg(transparent_black())
                .border(px(0.0))
                .modern_type(typography::TAB)
                .text_color(style::color(ColorRole::Text))
                .placeholder_color(octarium_ui_kit::input::placeholder_quiet)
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
        .child(when(
            move || !search_has_text.get(),
            move || {
                text(|| "⌘F".to_owned())
                    .flex_none()
                    .modern_type(typography::SECONDARY)
                    .text_color(style::color(ColorRole::Quiet))
            },
        ))
        .child(when(move || search_has_text.get(), {
            let pane = pane.clone();
            move || {
                let pane = pane.clone();
                icon_action("close", copy, MessageId::GitFilterClear)
                    .w(px(20.0))
                    .h(px(20.0))
                    .on_press(move || {
                        pane.update(|pane| pane.graph_filter.search = None);
                    })
            }
        }));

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
            .map(|author| author.name)
            .unwrap_or_else(|| tr(copy, MessageId::GitFilterAuthor))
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
            style::toolbar_filter_trigger(
                move || author_label.get(),
                move || filter.get().author.is_some(),
            )
            .max_w(px(120.0)),
        );

    let date_open = signal(false);
    let date_active = computed(move || {
        let f = filter.get();
        f.since.is_some() || f.until.is_some()
    });
    let date_label = computed(move || {
        let f = filter.get();
        match (f.since, f.until) {
            (None, None) => tr(copy, MessageId::GitFilterDate),
            (Some(s), Some(u)) => {
                if preset_bounds(DatePreset::Today) == Some((s, u)) {
                    tr(copy, MessageId::GitFilterDateToday)
                } else if preset_bounds(DatePreset::Last7Days) == Some((s, u)) {
                    tr(copy, MessageId::GitFilterDate7d)
                } else if preset_bounds(DatePreset::Last30Days) == Some((s, u)) {
                    tr(copy, MessageId::GitFilterDate30d)
                } else {
                    format!("{}~{}", local_day_text(s), local_day_text(u - 1))
                }
            }
            (Some(s), None) => format!("≥ {}", local_day_text(s)),
            (None, Some(u)) => format!("≤ {}", local_day_text(u - 1)),
        }
    });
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
        .w_full()
    };
    let date_preset_row = |label: MessageId, bounds: Option<DatePreset>| {
        let pane = pane.clone();
        button(ButtonTone::Ghost, ButtonSize::Compact)
            .w_full()
            .justify_start()
            .h(px(28.0))
            .px(px(space::SM))
            .rounded(px(shape::CONTROL))
            .on_press(move || {
                match bounds.and_then(preset_bounds) {
                    Some((since, until)) => pane.update(|pane| {
                        pane.graph_filter.since = Some(since);
                        pane.graph_filter.until = Some(until);
                    }),
                    None => pane.update(|pane| {
                        pane.graph_filter.since = None;
                        pane.graph_filter.until = None;
                    }),
                }
                date_open.set(false);
            })
            .child(text(move || tr(copy, label)).modern_type(typography::TAB))
    };
    let date_popover = popover()
        .open(move || Some(date_open.get()))
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(px(space::XS))
        .popup_style(|s| {
            s.modern_menu_card()
                .w(px(236.0))
                .p(px(space::SM))
                .flex_col()
                .gap(px(space::XS))
        })
        .on_open_change(move |event: &PopoverEvent| {
            if let PopoverEvent::OpenChange(next, _) = event {
                date_open.set(*next);
            }
        })
        .trigger(
            style::toolbar_filter_trigger(move || date_label.get(), move || date_active.get())
                .max_w(px(120.0)),
        )
        .child(
            view()
                .flex_col()
                .gap(px(space::XXS))
                .child(date_preset_row(MessageId::GitFilterDateAll, None))
                .child(date_preset_row(
                    MessageId::GitFilterDateToday,
                    Some(DatePreset::Today),
                ))
                .child(date_preset_row(
                    MessageId::GitFilterDate7d,
                    Some(DatePreset::Last7Days),
                ))
                .child(date_preset_row(
                    MessageId::GitFilterDate30d,
                    Some(DatePreset::Last30Days),
                ))
                .child(view().py(px(space::XXS)).child(style::divider()))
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
                )),
        );

    let path_open = signal(false);
    let path_label = computed(move || {
        filter
            .get()
            .path
            .map(|p| String::from_utf8_lossy(p.as_bytes()).into_owned())
            .unwrap_or_else(|| tr(copy, MessageId::GitFilterPath))
    });
    let path_popover = popover()
        .open(move || Some(path_open.get()))
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(px(space::XS))
        .popup_style(|s| {
            s.modern_menu_card()
                .w(px(244.0))
                .p(px(space::SM))
                .flex_col()
                .gap(px(space::XS))
        })
        .on_open_change(move |event: &PopoverEvent| {
            if let PopoverEvent::OpenChange(next, _) = event {
                path_open.set(*next);
            }
        })
        .trigger(
            style::toolbar_filter_trigger(
                move || path_label.get(),
                move || filter.get().path.is_some(),
            )
            .max_w(px(120.0)),
        )
        .child(
            view()
                .flex_col()
                .gap(px(space::XS))
                .child(
                    git_search_field(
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
                    .w_full(),
                )
                .child(when(move || filter.get().path.is_some(), {
                    let pane = pane.clone();
                    move || {
                        let pane = pane.clone();
                        button(ButtonTone::Ghost, ButtonSize::Compact)
                            .w_full()
                            .justify_start()
                            .h(px(26.0))
                            .on_press(move || {
                                path_text.set(String::new());
                                pane.update(|pane| {
                                    pane.graph_filter.path = None;
                                    pane.graph_filter.path_directory = false;
                                });
                                path_open.set(false);
                            })
                            .child(text(move || tr(copy, MessageId::GitFilterClear)))
                    }
                })),
        );

    let clear = when(move || has_clearable_filters.get(), {
        let pane = pane.clone();
        move || {
            let pane = pane.clone();
            button(ButtonTone::Ghost, ButtonSize::Compact)
                .h(px(dimension::GIT_FIELD_HEIGHT))
                .px(px(space::XS))
                .accessibility_label(move || Some(tr(copy, MessageId::GitFilterClear).into()))
                .on_press(move || {
                    pane.update(|pane| pane.graph_filter = Default::default());
                })
                .child(
                    text(move || tr(copy, MessageId::GitFilterClear))
                        .modern_type(typography::SECONDARY)
                        .truncate(),
                )
        }
    });

    let toggle_rail = icon_action("panel-left", copy, MessageId::GitBranches)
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
                        pane.branch_rail_collapsed = !pane.branch_rail_collapsed;
                    });
                } else {
                    rail_overlay.update(|open| *open = !*open);
                }
            }
        });

    let linear_toggle = icon_action("list", copy, MessageId::GitTileLinear)
        .selected(move || filter.get().first_parent)
        .disabled(move || blocked.get())
        .disabled_style(|s| s.opacity(1.0))
        .on_press({
            let pane = pane.clone();
            move || {
                if !blocked.get_untracked() {
                    pane.update(|pane| {
                        pane.graph_filter.first_parent = !pane.graph_filter.first_parent
                    });
                }
            }
        });

    let refresh_btn = when(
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
    );

    let inspector_toggle = icon_action("panel-right", copy, MessageId::GitToggleInspector)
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
                        pane.inspector_collapsed = !pane.inspector_collapsed;
                    });
                }
            }
        });

    view()
        .flex_col()
        .flex_none()
        .w_full()
        .child(
            view()
                .flex_row()
                .items_center()
                .h(px(44.0))
                .px(px(10.0))
                .gap(px(space::XS))
                .child(toggle_rail)
                .child(search_box)
                .child(author_select)
                .child(date_popover)
                .child(path_popover)
                .child(clear)
                .child(
                    view()
                        .flex_none()
                        .w(px(1.0))
                        .h(px(16.0))
                        .mx(px(space::XXS))
                        .bg(style::line_border())
                        .accessibility_elements_hidden(true),
                )
                .child(linear_toggle)
                .child(refresh_btn)
                .child(inspector_toggle),
        )
        .child(style::divider())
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
        .h(px(30.0))
        .flex_none()
        .flex_row()
        .items_center()
        .px(px(space::XS))
        .gap(px(space::SM))
        .bg(style::wash_surface())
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
        .child(
            graph_cell(label(MessageId::GitGraphTime), move || columns.get().time)
                .text_right()
                .pr(px(space::SM)),
        )
        .child(when(
            move || columns.get().hash,
            move || graph_cell(label(MessageId::GitGraphHash), || 72.).text_right(),
        ))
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
                labels::ref_pill(
                    tip.get().kind.icon(),
                    move || tip.get().label.clone(),
                    move || tip.get().role,
                )
            },
        ))
        .child(
            text(move || entry.get().target.commit.subject)
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .modern_type(typography::TAB)
                .text_color(style::color(ColorRole::Text)),
        )
}

fn paint(row: &LaneRow, merge: bool, head: bool, selected: bool, step: f32) -> Painter {
    let x = |lane: usize| LANES_INSET + (lane.min(MAX_LANES - 1) as f32 + 0.5) * step;
    let center = ROW / 2.0;
    let ink = |index| {
        let color: AdaptiveColor = style::color(style::git_lane(index)).into();
        if dark() { color.dark } else { color.light }
    };
    let mut p = Painter::new().line_width(2.0);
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
    p = node(p.fill_color(fill), 3.3).fill();
    if merge || head || selected {
        p = node(
            p.stroke_color(ink(row.color)),
            if head || selected { 4.8 } else { 3.3 },
        )
        .stroke();
    }
    p
}

fn branch_rail(ctx: TileContext, close_overlay: Rc<dyn Fn()>) -> AnyElement {
    let model = ctx.model;
    let copy = ctx.copy;
    let pane = ctx.pane.clone();
    let workspace = pane.workspace().clone();
    let query = signal(String::new());
    let search_open = signal(false);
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
    let tags = computed(move || {
        model.with(|m| {
            let mut tags = m
                .graph
                .as_ref()
                .map(|page| page.value.tags.clone())
                .unwrap_or_default();
            tags.sort_by(|a, b| b.reference.cmp(&a.reference));
            tags.dedup_by(|a, b| a.reference == b.reference);
            tags
        })
    });
    let head_branch = computed(move || model.with(head_branch_of));
    let active_branch = computed({
        let pane = pane.clone();
        move || pane.state().graph_filter.branch
    });
    let active_tag = computed({
        let pane = pane.clone();
        move || pane.state().graph_filter.tag
    });

    let group_keys = computed(move || {
        let mut keys = vec!["local".to_owned()];
        for branch in branches.get() {
            if branch.remote {
                let remote = branch
                    .reference
                    .strip_prefix("refs/remotes/")
                    .and_then(|rest| rest.split_once('/').map(|(remote, _)| remote.to_owned()))
                    .unwrap_or_else(|| branch.reference.clone());
                let key = format!("remote:{remote}");
                if !keys.contains(&key) {
                    keys.push(key);
                }
            }
        }
        if !tags.with(Vec::is_empty) {
            keys.push("tags".to_owned());
        }
        keys
    });
    let all_collapsed = computed(move || {
        let keys = group_keys.get();
        !keys.is_empty() && collapsed.with(|set| keys.iter().all(|key| set.contains(key)))
    });

    let rail_rows = computed(move || -> Vec<RailRow> {
        let needle = query.get().to_lowercase();
        let collapsed_now = collapsed.get();
        let active_b = active_branch.get();
        let active_t = active_tag.get();
        let current_branch = head_branch.get();
        let all = branches.with(|branches| branches.clone());
        let all_tags = tags.with(|tags| tags.clone());
        let matches_branch = |branch: &GitBranch| {
            needle.is_empty()
                || branch_name(&branch.reference)
                    .to_lowercase()
                    .contains(&needle)
        };
        let matches_tag = |tag: &GitTag| {
            needle.is_empty() || tag_name(&tag.reference).to_lowercase().contains(&needle)
        };
        let mut rows = vec![RailRow::All {
            selected: active_b.is_none() && active_t.is_none(),
        }];
        let local_key = "local".to_owned();
        let local_open = !collapsed_now.contains(&local_key);
        let local = all
            .iter()
            .filter(|branch| !branch.remote && matches_branch(branch))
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
                    let selected = active_b.as_deref() == Some(branch.reference.as_str());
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
            .filter(|branch| branch.remote && matches_branch(branch))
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
            let remote_label = copy.with(|i18n| {
                i18n.borrow_mut().tr(
                    MessageId::GitRemoteGroup,
                    &[("remote", UiValue::Text(remote.clone()))],
                )
            });
            rows.push(RailRow::Header {
                key,
                label: remote_label,
                count,
                expanded: open,
            });
            if open {
                for branch in entries {
                    let current = current_branch.as_deref() == Some(branch.reference.as_str());
                    let selected = active_b.as_deref() == Some(branch.reference.as_str());
                    rows.push(RailRow::Branch {
                        branch,
                        current,
                        selected,
                    });
                }
            }
        }
        let matching_tags = all_tags.into_iter().filter(matches_tag).collect::<Vec<_>>();
        if !matching_tags.is_empty() {
            let key = "tags".to_owned();
            let open = !collapsed_now.contains(&key);
            rows.push(RailRow::Header {
                key,
                label: tr(copy, MessageId::GitTags),
                count: matching_tags.len(),
                expanded: open,
            });
            if open {
                for tag in matching_tags {
                    let selected = active_t.as_deref() == Some(tag.reference.as_str());
                    rows.push(RailRow::Tag { tag, selected });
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
            RailRow::Tag { tag, .. } => format!("tag:{}", tag.reference),
        },
        {
            let pane = pane.clone();
            let close_overlay = close_overlay.clone();
            move |entry, _| {
                let pane = pane.clone();
                let close_overlay = close_overlay.clone();
                let is_header = move || matches!(entry.get(), RailRow::Header { .. });
                let is_branch = move || matches!(entry.get(), RailRow::Branch { .. });
                let is_tag = move || matches!(entry.get(), RailRow::Tag { .. });
                let is_all = move || matches!(entry.get(), RailRow::All { .. });
                let is_remote = move || {
                    matches!(
                        entry.get(),
                        RailRow::Branch {
                            branch: GitBranch { remote: true, .. },
                            ..
                        }
                    )
                };
                let is_current =
                    move || matches!(entry.get(), RailRow::Branch { current: true, .. });
                let is_disabled = move || {
                    matches!(
                        entry.get(),
                        RailRow::Tag {
                            tag: GitTag { target: None, .. },
                            ..
                        }
                    )
                };
                let selected = move || match entry.get() {
                    RailRow::All { selected } => selected,
                    RailRow::Branch { selected, .. } => selected,
                    RailRow::Tag { selected, .. } => selected,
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
                    RailRow::Tag { tag, .. } => tag_name(&tag.reference),
                };
                let trailing_count = move || match row() {
                    RailRow::Header { count, .. } => Some(count.to_string()),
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
                    RailRow::Tag { tag, .. } => tag_name(&tag.reference),
                };
                let pressed = {
                    let pane = pane.clone();
                    let close_overlay = close_overlay.clone();
                    move || match entry.get_untracked() {
                        RailRow::All { .. } => {
                            pane.update(|pane| {
                                pane.view = GitPaneView::Graph;
                                pane.graph_filter.branch = None;
                                pane.graph_filter.tag = None;
                            });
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
                                pane.view = GitPaneView::Graph;
                                pane.graph_filter.branch = Some(branch.reference);
                                pane.graph_filter.tag = None;
                            });
                            close_overlay();
                        }
                        RailRow::Tag { tag, .. } => {
                            if tag.target.is_some() {
                                pane.update(|pane| {
                                    pane.view = GitPaneView::Graph;
                                    pane.graph_filter.tag = Some(tag.reference);
                                    pane.graph_filter.branch = None;
                                });
                                close_overlay();
                            }
                        }
                    }
                };
                let row_icon = move || {
                    if is_all() {
                        "git-all"
                    } else if is_tag() {
                        "tag"
                    } else if is_remote() {
                        "cloud"
                    } else {
                        "git-branch"
                    }
                };
                button(ButtonTone::Ghost, ButtonSize::Compact)
                    .flex_row()
                    .items_center()
                    .justify_start()
                    .w_full()
                    .min_w(px(0.0))
                    .h(px(30.0))
                    .pl(move || {
                        px(if is_branch() || is_tag() {
                            space::LG
                        } else {
                            space::XS
                        })
                    })
                    .pr(px(space::XS))
                    .gap(px(space::XS))
                    .rounded(px(6.0))
                    .disabled(is_disabled)
                    .selected(selected)
                    .selected_style(|s| s.bg(style::color(ColorRole::Selection)))
                    .hover(|s| {
                        s.bg(move || {
                            if selected() {
                                style::color(ColorRole::Selection).into()
                            } else {
                                style::wash_surface()
                            }
                        })
                    })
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
                    .child(when(
                        move || !is_header(),
                        move || {
                            nsh_core::element::svg(move || {
                                nsh_core::element::ImageSrc::svg_markup(
                                    octarium_ui_kit::icons::markup(row_icon()).unwrap_or_default(),
                                )
                            })
                            .size(px(14.0))
                            .flex_none()
                            .text_color(move || {
                                style::color(if selected() || is_current() {
                                    ColorRole::Link
                                } else {
                                    ColorRole::Muted
                                })
                            })
                            .accessibility_elements_hidden(true)
                        },
                    ))
                    .child(
                        text(label)
                            .modern_type(typography::TAB)
                            .style_when(is_header, |s| {
                                s.modern_type(typography::SECONDARY)
                                    .font_weight(weight::STRONG)
                            })
                            .style_when(
                                move || selected() || is_current(),
                                |s| s.font_weight(weight::EMPHASIS),
                            )
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_color(move || {
                                style::color(if selected() {
                                    ColorRole::Link
                                } else if is_header() {
                                    ColorRole::Muted
                                } else if is_current() {
                                    ColorRole::Text
                                } else {
                                    ColorRole::Body
                                })
                            }),
                    )
                    .child(when(is_current, move || {
                        style::icon("check")
                            .size(px(13.0))
                            .flex_none()
                            .text_color(style::color(ColorRole::Link))
                            .accessibility_elements_hidden(true)
                    }))
                    .child(when(
                        move || trailing_count().is_some(),
                        move || {
                            text(move || trailing_count().unwrap_or_default())
                                .modern_type(typography::SECONDARY)
                                .tabular_nums()
                                .flex_none()
                                .text_color(style::color(ColorRole::Quiet))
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
                .h(px(dimension::PANE_HEADER))
                .gap(px(space::XXS))
                .px(px(space::SM))
                .child(
                    text(move || tr(copy, MessageId::GitBranches))
                        .modern_type(typography::TAB)
                        .font_weight(weight::STRONG)
                        .text_color(style::color(ColorRole::Text))
                        .flex_1()
                        .truncate(),
                )
                .child(
                    icon_action("search", copy, MessageId::GitFilterBranches)
                        .selected(move || search_open.get())
                        .on_press(move || {
                            if search_open.get_untracked() {
                                query.set(String::new());
                                search_open.set(false);
                            } else {
                                search_open.set(true);
                            }
                        }),
                )
                .child(when(
                    move || !all_collapsed.get(),
                    move || {
                        icon_action("fold", copy, MessageId::GitCollapseGroups).on_press(
                            move || {
                                let keys = group_keys.get_untracked();
                                collapsed.update(|set| {
                                    for key in keys {
                                        set.insert(key);
                                    }
                                });
                            },
                        )
                    },
                ))
                .child(when(
                    move || all_collapsed.get(),
                    move || {
                        icon_action("unfold", copy, MessageId::GitExpandGroups).on_press(
                            move || {
                                collapsed.update(|set| set.clear());
                            },
                        )
                    },
                )),
        )
        .child(style::divider())
        .child(when(
            move || search_open.get(),
            move || {
                view()
                    .px(px(space::SM))
                    .pt(px(space::XS))
                    .pb(px(space::XS))
                    .child(
                        git_search_field(
                            nsh_base::input()
                                .label(move || tr(copy, MessageId::GitBranches))
                                .placeholder(move || tr(copy, MessageId::GitFilterBranches))
                                .value(move || query.get())
                                .on_change(move |value: &str| {
                                    query.set(value[..value.floor_char_boundary(128)].to_owned());
                                }),
                        )
                        .w_full(),
                    )
            },
        ))
        .child(
            style::quiet_scroll()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .px(px(space::XS))
                .py(px(space::XS))
                .gap(px(1.0))
                .child(rail_list),
        )
        .into_element()
}
