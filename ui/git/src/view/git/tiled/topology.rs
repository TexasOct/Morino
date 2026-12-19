//! The branch tree and its immutable merge-base comparisons.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::git::{
    GitBranchNode, GitBranchTopology, GitCommit, GitCommitTarget, GitGraphCursor, GitGraphFilter,
    GitGraphPage, GitGraphQuery, GitObservation, GitRepository,
};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::badge::BadgeTone;
use octarium_ui_kit::button::{ButtonSize, ButtonTone, button};
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space};

use super::{
    GitCopy, GitTile, TileControls, branch_name, head, icon_action, labels, read_button, tr,
};
use crate::{
    pane::{GitPaneBinding, GitPaneView},
    reader::GitAction,
};

/// The branch rail starts at this width and never shrinks below the minimum
/// while the pane still has room for a detail beside it.
const RAIL_DEFAULT: f32 = 310.0;
const RAIL_MIN: f32 = 180.0;
/// One derivation column per ancestor. Deep paths stop at three columns; the
/// card still names its immediate parent, so the relationship never hides.
const INDENT: f32 = 18.0;
/// The spine meets a card on its first text row, not at the card's top edge.
const ELBOW: f32 = 21.0;
const MAX_DEPTH: usize = 3;
/// Older ancestors are loaded on demand while the timeline scrolls.
const TIMELINE_PAGE: u32 = 50;
const TIMELINE_ROW_HEIGHT: f32 = 56.0;

pub(super) fn query() -> GitAction {
    GitAction::Graph(GitGraphQuery {
        filter: Default::default(),
        limit: 100,
        cursor: None,
        topology: true,
    })
}

fn timeline_query(reference: &str, cursor: Option<GitGraphCursor>) -> GitGraphQuery {
    GitGraphQuery {
        filter: GitGraphFilter {
            branch: Some(reference.to_owned()),
            search: None,
            first_parent: true,
            ..Default::default()
        },
        limit: TIMELINE_PAGE,
        cursor,
        topology: false,
    }
}

fn ancestry<'a>(
    topology: &'a GitBranchTopology,
    node: &'a GitBranchNode,
) -> Vec<&'a GitBranchNode> {
    let mut path = vec![node];
    while let Some(parent) = path
        .last()
        .and_then(|n| n.parent.as_ref())
        .and_then(|parent| {
            topology
                .nodes
                .iter()
                .find(|n| &n.branch.reference == parent)
        })
    {
        if path.contains(&parent) {
            break;
        }
        path.push(parent);
    }
    path.reverse();
    path
}

fn children_of<'a>(topology: &'a GitBranchTopology, reference: &str) -> Vec<&'a GitBranchNode> {
    let mut children: Vec<_> = topology
        .nodes
        .iter()
        .filter(|node| node.parent.as_deref() == Some(reference))
        .collect();
    children.sort_by(|a, b| a.branch.reference.cmp(&b.branch.reference));
    children
}

fn target(
    obs: &GitObservation<GitBranchTopology>,
    commit: GitCommit,
    range_base: Option<String>,
) -> GitCommitTarget {
    GitCommitTarget {
        service: obs.service.clone(),
        workspace: obs.workspace.clone(),
        repository: obs.repository.clone(),
        commit,
        range_base,
    }
}

fn is_merged(node: &GitBranchNode) -> bool {
    node.ahead == Some(0) && node.behind.is_some_and(|behind| behind > 0) && node.parent.is_some()
}

fn is_equal(node: &GitBranchNode) -> bool {
    node.ahead == Some(0) && node.behind == Some(0) && node.parent.is_some()
}

fn status(node: &GitBranchNode, baseline: bool) -> (MessageId, BadgeTone) {
    match (baseline, node.branch.current, node.ahead, node.behind) {
        (true, true, _, _) => (MessageId::GitTopologyBaselineHead, BadgeTone::Accent),
        (true, false, _, _) => (MessageId::GitTopologyBaseline, BadgeTone::Accent),
        (_, _, None, _) => (MessageId::GitTopologyUnrelated, BadgeTone::Neutral),
        (_, _, Some(0), Some(0)) if node.parent.is_some() => {
            (MessageId::GitTopologyEqual, BadgeTone::Neutral)
        }
        (_, _, Some(0), _) if node.parent.is_some() => {
            (MessageId::GitTopologyMerged, BadgeTone::Success)
        }
        (_, _, _, Some(behind)) if behind > 0 => {
            (MessageId::GitTopologyDiverged, BadgeTone::Warning)
        }
        _ => (MessageId::GitTopologyActive, BadgeTone::Neutral),
    }
}

fn surface() -> View {
    view()
        .min_w(px(0.0))
        .rounded(px(style::shape::CARD))
        .border(px(dimension::BORDER))
        .border_color(style::line_border())
        .bg(style::wash_surface())
}

fn heading(copy: GitCopy, id: MessageId) -> impl IntoElement {
    text(move || tr(copy, id))
        .modern_type(style::typography::TAB)
        .text_color(style::color(ColorRole::Text))
}

#[derive(Clone, PartialEq)]
struct TimelineItem {
    target: GitCommitTarget,
    mark: TimelineMark,
    first: bool,
    last: bool,
}

fn timeline_items(
    obs: &GitObservation<GitBranchTopology>,
    node: &GitBranchNode,
    page: Option<&GitObservation<GitGraphPage>>,
) -> (Vec<TimelineItem>, Option<GitGraphCursor>) {
    let merged = is_merged(node);
    let equal = is_equal(node);
    let base_oid = node.base.as_ref().map(|base| base.oid.as_str());
    let next = page.and_then(|page| page.value.next.clone());
    let mut commits = page
        .map(|page| page.value.commits.clone())
        .unwrap_or_else(|| node.commits.clone());
    if commits.is_empty() {
        commits.push(node.tip.clone());
    }
    let mut rows: Vec<(GitCommit, TimelineMark)> = commits
        .into_iter()
        .map(|commit| {
            let mark = if commit.oid == node.tip.oid {
                TimelineMark::Tip
            } else if !merged && !equal && Some(commit.oid.as_str()) == base_oid {
                TimelineMark::Fork
            } else {
                TimelineMark::Commit
            };
            (commit, mark)
        })
        .collect();
    if let Some(base) = &node.base
        && !merged
        && !equal
        && base.oid != node.tip.oid
        && !rows.iter().any(|(commit, _)| commit.oid == base.oid)
        && (page.is_none() || next.is_none())
    {
        rows.push((base.clone(), TimelineMark::Fork));
    }
    let len = rows.len();
    let items = rows
        .into_iter()
        .enumerate()
        .map(|(index, (commit, mark))| TimelineItem {
            target: target(obs, commit, None),
            mark,
            first: index == 0,
            last: index + 1 == len,
        })
        .collect();
    (items, next)
}

fn chain_row(reference: String, role: ColorRole) -> nsh_base::ButtonElement {
    button(ButtonTone::Ghost, ButtonSize::Compact)
        .w(auto())
        .min_w(px(0.0))
        .px(px(space::XXS))
        .py(px(space::XXS))
        .gap(px(0.0))
        .child(labels::branch_chip(move || reference.clone(), move || role))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn panel(
    model: Prop<crate::reader::GitView>,
    blocked: Memo<bool>,
    tile: Memo<Option<GitTile>>,
    visible: Memo<bool>,
    wide: Memo<bool>,
    controls: TileControls,
    pane: GitPaneBinding,
    read: Rc<dyn Fn(GitAction)>,
    copy: GitCopy,
    reload: Signal<u64>,
) -> impl IntoElement {
    let entries = computed(move || model.with(|m| m.topology.clone()));
    let active_branch = {
        let pane = pane.clone();
        computed(move || {
            let obs = entries.get()?;
            pane.state()
                .topology_branch
                .filter(|name| obs.value.nodes.iter().any(|n| &n.branch.reference == name))
                .or_else(|| {
                    wide.get()
                        .then(|| {
                            obs.value
                                .nodes
                                .iter()
                                .find(|node| node.branch.current)
                                .map(|node| node.branch.reference.clone())
                        })
                        .flatten()
                })
                .or_else(|| obs.value.baseline.clone())
        })
    };
    // A background refresh keeps the accepted tree on screen; the rail reports
    // it instead of hiding content behind a loading state.
    let refreshing = computed(move || entries.get().is_some() && model.with(|m| m.loading));
    let limited = computed(move || entries.get().is_some_and(|obs| obs.value.limited));
    // The branch rail and its detail form one resizable split; the ratio is the
    // reader's choice until the pane is too narrow to honour it.
    let rail_size = signal(Size::new(Points(0.0), Points(0.0)));

    let split = {
        let pane = pane.clone();
        computed(move || {
            let size = rail_size.get();
            let vertical = wide.get();
            let total = if vertical {
                size.height.0
            } else {
                size.width.0
            };
            let seam = dimension::BORDER.min(total);
            let available = (total - seam).max(0.);
            let min = RAIL_MIN.min(available * 0.5);
            let default = if vertical {
                0.28
            } else {
                (RAIL_DEFAULT / available.max(1.)).clamp(0.25, 0.75)
            };
            let rail = (available * pane.state().topology_rail_ratio.unwrap_or(default))
                .clamp(min, available - min);
            octarium_ui_surface::frame::SplitterLayout {
                bounds: if vertical {
                    [0., rail, size.width.0, seam]
                } else {
                    [rail, 0., seam, size.height.0]
                },
                available,
                ratio: rail / available.max(1.),
            }
        })
    };
    let open = controls.open;
    let open_worktree = controls.open_worktree;
    let navigate: Rc<dyn Fn(GitCommitTarget)> = Rc::new(move |target| {
        if let Some(tile) = tile.get_untracked() {
            open(tile.scope, Some(target));
        }
    });

    // The timeline is requested for the selected branch. Topology previews
    // paint immediately; accepted pages replace the preview from the tip.
    let last_timeline = signal(None::<(String, u64, GitRepository)>);
    effect({
        let read = read.clone();
        move || {
            let Some(obs) = entries.get() else {
                last_timeline.set(None);
                return;
            };
            if !visible.get() {
                last_timeline.set(None);
                return;
            }
            let Some(reference) = active_branch.get() else {
                return;
            };
            if model.with(|m| m.loading) {
                return;
            }
            let identity = (reference.clone(), obs.revision, obs.repository.clone());
            if last_timeline.get_untracked().as_ref() == Some(&identity) {
                return;
            }
            last_timeline.set(Some(identity));
            read(GitAction::Timeline(timeline_query(&reference, None)));
        }
    });
    let timeline_view = computed(move || {
        let obs = entries.get()?;
        let reference = active_branch.get()?;
        let node = obs
            .value
            .nodes
            .iter()
            .find(|node| node.branch.reference == reference)?;
        let page = model.with(|m| {
            if m.timeline_branch.as_deref() != Some(reference.as_str()) {
                return None;
            }
            m.timeline.clone().filter(|page| {
                page.service == obs.service
                    && page.workspace == obs.workspace
                    && page.repository == obs.repository
            })
        });
        let (items, next) = timeline_items(&obs, node, page.as_deref());
        Some((items, next, page.is_some()))
    });
    let timeline_rows = computed(move || {
        timeline_view
            .get()
            .map(|(items, _, _)| items)
            .unwrap_or_default()
    });
    {
        let pane = pane.clone();
        effect(move || {
            if visible.get() && wide.get() {
                let selection = pane.state().selected;
                if let Some(first) = timeline_rows.with(|rows| {
                    (!rows.iter().any(|r| Some(&r.target) == selection.as_ref()))
                        .then(|| rows.first().map(|row| row.target.clone()))
                        .flatten()
                }) {
                    pane.select_commit(first);
                }
            }
        });
    }
    let timeline_next = computed(move || timeline_view.get().and_then(|(_, next, _)| next));
    let timeline_loaded =
        computed(move || timeline_view.get().is_some_and(|(_, _, loaded)| loaded));
    // Wait for the branch page to settle before admitting a detail read.
    // Both operations share the same single-flight reader.
    {
        let requested = signal(None);
        let read = read.clone();
        let pane = pane.clone();
        effect(move || {
            if !visible.get() || !wide.get() || !timeline_loaded.get() {
                requested.set(None);
                return;
            }
            let Some(target) = pane.state().selected else {
                return;
            };
            if !timeline_rows.with(|rows| rows.iter().any(|row| row.target == target)) {
                return;
            }
            if model.with(|m| {
                m.loading
                    || (m.target.as_ref() == Some(&target)
                        && m.changes.as_ref().is_some_and(|c| {
                            c.commit == target.commit && c.base == target.comparison_base()
                        }))
            }) {
                return;
            }
            let identity = (target.clone(), reload.get());
            if requested.get_untracked().as_ref() != Some(&identity) {
                requested.set(Some(identity));
                read(GitAction::Changes(target));
            }
        });
    }
    let asked = signal(None::<(u64, GitGraphCursor)>);
    let load_older = {
        let read = read.clone();
        move |automatic: bool| {
            if timeline_next.get_untracked().is_none()
                || model.with_untracked(|m| m.loading)
                || (automatic && model.with_untracked(|m| m.timeline_error.is_some()))
            {
                return;
            }
            let Some(reference) = active_branch.get_untracked() else {
                return;
            };
            if let Some((revision, cursor)) = model.with_untracked(|m| {
                if m.timeline_branch.as_deref() != Some(reference.as_str()) {
                    return None;
                }
                let page = m.timeline.as_ref()?;
                Some((page.revision, page.value.next.clone()?))
            }) && (!automatic
                || asked.get_untracked().as_ref() != Some(&(revision, cursor.clone())))
            {
                asked.set(Some((revision, cursor.clone())));
                read(GitAction::Timeline(timeline_query(
                    &reference,
                    Some(cursor),
                )));
            }
        }
    };

    let branch_list = {
        let pane = pane.clone();
        dynamic(move || {
            let obs = entries.get()?;
            let mut rows = obs.value.nodes.iter().collect::<Vec<_>>();
            let baseline = obs.value.baseline.as_deref();
            rows.sort_by_cached_key(|node| {
                let path = ancestry(&obs.value, node);
                (
                    path.first().map(|n| n.branch.reference.as_str()) != baseline,
                    path.iter().map(|n| &n.branch.reference).collect::<Vec<_>>(),
                )
            });
            if rows.is_empty() {
                return Some(octarium_ui_kit::surface::empty_state(
                    "git-branch",
                    move || tr(copy, MessageId::GitTopologyTitle),
                    move || tr(copy, MessageId::GitTopologyDescription),
                ));
            }
            if wide.get() {
                if rows.iter().any(|node| !node.branch.remote) {
                    rows.retain(|node| !node.branch.remote);
                    rows.sort_by_key(|node| !node.branch.current);
                }
                return Some(branch_map(&rows, pane.clone(), active_branch));
            }
            let mut tree = view()
                .flex_col()
                .min_w(px(0.0))
                .px(px(space::XS))
                .py(px(space::SM));
            for node in rows {
                let reference = node.branch.reference.clone();
                let role = labels::branch_role(&reference);
                let is_baseline = baseline == Some(reference.as_str());
                let path = ancestry(&obs.value, node);
                let chosen = {
                    let reference = reference.clone();
                    computed(move || active_branch.with(|name| name.as_ref() == Some(&reference)))
                };
                let (state, tone) = status(node, is_baseline);
                let merged = is_merged(node);
                let equal = is_equal(node) && !is_baseline;
                let current = node.branch.current;
                let oid = head::short_oid(&node.tip.oid).to_owned();
                let mut card = surface()
                    .relative()
                    .flex_col()
                    .gap(px(space::XS))
                    .w_full()
                    .p(px(space::SM))
                    .bg(move || {
                        if chosen.get() {
                            style::color(ColorRole::Selection).into()
                        } else {
                            style::wash_surface()
                        }
                    })
                    .border_color(move || -> AdaptiveColor {
                        if chosen.get() {
                            style::tint(role, 0.58).into()
                        } else {
                            style::line_border()
                        }
                    })
                    // A tinted edge marks the open branch without changing the
                    // card's geometry; the dot and rail carry the same colour.
                    .child(when(
                        move || chosen.get(),
                        move || {
                            view()
                                .absolute()
                                .left(px(0.0))
                                .top(px(space::SM))
                                .bottom(px(space::SM))
                                .w(px(2.0))
                                .rounded_full()
                                .bg(style::color(role))
                        },
                    ))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::XS))
                            .min_w(px(0.0))
                            .child(octarium_ui_kit::badge::dot(move || role))
                            .child(
                                text(branch_name(&reference))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .modern_type(style::typography::CODE)
                                    .font_family("monospace")
                                    .text_color(style::color(ColorRole::Text)),
                            )
                            .child(when(
                                move || current && !is_baseline,
                                move || {
                                    labels::status_chip(
                                        move || tr(copy, MessageId::GitHeadTag),
                                        BadgeTone::Accent,
                                    )
                                },
                            )),
                    );
                if let Some(parent) = &node.parent {
                    let parent_reference = parent.clone();
                    let parent_role = labels::branch_role(&parent_reference);
                    let parent_label = branch_name(&parent_reference);
                    card = card.child(
                        view()
                            .flex_row()
                            .items_center()
                            .flex_wrap()
                            .gap(px(space::XS))
                            .min_w(px(0.0))
                            .child(
                                style::icon("git-branch")
                                    .size(px(10.0))
                                    .flex_none()
                                    .text_color(style::tint(parent_role, 0.92)),
                            )
                            .child(
                                text(move || tr(copy, MessageId::GitTopologyDerivedFrom))
                                    .modern_secondary(),
                            )
                            .child(inline_branch(parent_label, parent_role)),
                    );
                }
                let show_divergence = !is_baseline && !equal;
                card = card.child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(space::XS))
                        .min_w(px(0.0))
                        .child(labels::status_chip(move || tr(copy, state), tone))
                        .child(
                            node.ahead
                                .zip(node.behind)
                                .filter(|_| show_divergence)
                                .map(|(ahead, behind)| divergence(ahead, behind)),
                        ),
                );
                let base = node
                    .base
                    .as_ref()
                    .filter(|base| !merged && !equal && base.oid != node.tip.oid)
                    .map(|base| head::short_oid(&base.oid).to_owned());
                let upstream = node.branch.upstream.clone().filter(|upstream| {
                    Some(upstream.as_str()) != node.parent.as_deref()
                        && upstream.as_str() != reference.as_str()
                });
                let worktree = obs
                    .value
                    .worktrees
                    .iter()
                    .find(|w| {
                        w.branch.as_deref() == Some(reference.as_str()) && !w.bare && !w.detached
                    })
                    .map(|worktree| {
                        worktree
                            .path
                            .file_name()
                            .unwrap_or(worktree.path.as_os_str())
                            .to_string_lossy()
                            .into_owned()
                    });
                let mut footer = view()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap(px(space::XS))
                    .min_w(px(0.0))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::XXS))
                            .min_w(px(0.0))
                            .child(
                                text(move || tr(copy, MessageId::GitTopologyTip))
                                    .modern_secondary(),
                            )
                            .child(
                                text(oid)
                                    .modern_type(style::typography::CODE)
                                    .font_family("monospace")
                                    .tabular_nums()
                                    .text_color(style::color(ColorRole::Muted)),
                            ),
                    );
                if let Some(base) = base {
                    footer = footer.child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::XXS))
                            .min_w(px(0.0))
                            .child(
                                text(move || tr(copy, MessageId::GitTopologyBase))
                                    .modern_secondary(),
                            )
                            .child(
                                text(base)
                                    .modern_type(style::typography::CODE)
                                    .font_family("monospace")
                                    .tabular_nums()
                                    .text_color(style::color(ColorRole::Muted)),
                            ),
                    );
                }
                if let Some(upstream) = upstream {
                    let role = labels::branch_role(&upstream);
                    let label = branch_name(&upstream);
                    footer = footer.child(
                        view()
                            .flex_row()
                            .items_center()
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .gap(px(space::XXS))
                            .child(
                                text(move || tr(copy, MessageId::GitTopologyTracking))
                                    .modern_secondary(),
                            )
                            .child(inline_branch(label, role)),
                    );
                }
                if let Some(worktree) = worktree {
                    footer = footer.child(
                        octarium_ui_kit::badge::chip(BadgeTone::Neutral)
                            .min_w(px(0.0))
                            .child(
                                style::icon("worktree")
                                    .size(px(dimension::COMPACT_ICON))
                                    .flex_none(),
                            )
                            .child(text(worktree).min_w(px(0.0)).truncate()),
                    );
                }
                card = card.child(footer);
                tree = tree.child(
                    view()
                        .flex_row()
                        .items_stretch()
                        .min_w(px(0.0))
                        .child(branch_guides(&path))
                        .child(
                            read_button()
                                .flex_1()
                                .min_w(px(0.0))
                                .rounded(px(style::shape::CARD))
                                .p(px(space::XXS))
                                .justify_start()
                                .accessibility_label({
                                    let label = branch_name(&reference);
                                    move || Some(label.clone().into())
                                })
                                .on_press({
                                    let pane = pane.clone();
                                    move || {
                                        let reference = reference.clone();
                                        pane.update(|pane| {
                                            pane.topology_branch = Some(reference.clone());
                                        });
                                    }
                                })
                                .child(card),
                        ),
                );
            }
            Some(tree)
        })
    };
    let details = {
        let pane = pane.clone();
        let scroll_older = load_older.clone();
        let retry_older = load_older;
        dynamic(move || {
            let obs = entries.get()?;
            let reference = active_branch.get()?;
            let node = obs
                .value
                .nodes
                .iter()
                .find(|n| n.branch.reference == reference)?;
            let name = branch_name(&reference);
            let role = labels::branch_role(&reference);
            let copy_name = name.clone();
            let is_baseline = obs.value.baseline.as_deref() == Some(reference.as_str());
            let current = node.branch.current;
            let (state, tone) = status(node, is_baseline);
            let chain_nodes = ancestry(&obs.value, node);
            let mut chain = view()
                .flex_row()
                .items_center()
                .gap(px(space::XS))
                .flex_wrap()
                .min_w(px(0.0));
            for (index, entry) in chain_nodes.iter().enumerate() {
                if index > 0 {
                    chain = chain.child(
                        style::icon("chevron-right")
                            .size(px(10.0))
                            .flex_none()
                            .text_color(style::color(ColorRole::Quiet)),
                    );
                }
                let entry_reference = entry.branch.reference.clone();
                let entry_label = branch_name(&entry_reference);
                let entry_role = labels::branch_role(&entry_reference);
                let entry_is_current = entry.branch.reference == reference;
                let open_entry = pane.clone();
                chain = chain.child(
                    read_button()
                        .w(auto())
                        .min_w(px(0.0))
                        .px(px(space::XXS))
                        .py(px(space::XXS))
                        .selected(move || entry_is_current)
                        .on_press(move || {
                            let reference = entry_reference.clone();
                            open_entry.update(|pane| {
                                pane.topology_branch = Some(reference.clone());
                            });
                        })
                        .child(labels::branch_chip(
                            move || entry_label.clone(),
                            move || entry_role,
                        )),
                );
            }
            let children = children_of(&obs.value, &reference);
            let children_row = if children.is_empty() {
                None
            } else {
                let mut row = view()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap(px(space::XS))
                    .min_w(px(0.0));
                for child in children {
                    let child_reference = child.branch.reference.clone();
                    let child_label = branch_name(&child_reference);
                    let child_role = labels::branch_role(&child_reference);
                    let open_child = pane.clone();
                    row = row.child(chain_row(child_label, child_role).on_press(move || {
                        let reference = child_reference.clone();
                        open_child.update(|pane| {
                            pane.topology_branch = Some(reference.clone());
                        });
                    }));
                }
                Some(row)
            };
            let upstream = node.branch.upstream.clone().filter(|upstream| {
                Some(upstream.as_str()) != node.parent.as_deref()
                    && upstream.as_str() != reference.as_str()
            });
            let mut path_body = view().flex_col().gap(px(space::SM)).min_w(px(0.0));
            if chain_nodes.len() > 1 || children_row.is_none() {
                path_body = path_body.child(chain);
            }
            if let Some(children_row) = children_row {
                path_body = path_body.child(
                    view()
                        .flex_col()
                        .gap(px(space::XS))
                        .min_w(px(0.0))
                        .child(
                            text(move || tr(copy, MessageId::GitTopologyChildren))
                                .modern_secondary(),
                        )
                        .child(children_row),
                );
            }
            if let Some(upstream) = upstream {
                let upstream_role = labels::branch_role(&upstream);
                let upstream_label = branch_name(&upstream);
                let exists = obs
                    .value
                    .nodes
                    .iter()
                    .any(|node| node.branch.reference == upstream);
                let mut tracking = view()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap(px(space::XS))
                    .min_w(px(0.0))
                    .child(
                        text(move || tr(copy, MessageId::GitTopologyTracking)).modern_secondary(),
                    );
                if exists {
                    let open_upstream = pane.clone();
                    let upstream_ref = upstream.clone();
                    tracking = tracking.child(chain_row(upstream_label, upstream_role).on_press(
                        move || {
                            let reference = upstream_ref.clone();
                            open_upstream.update(|pane| {
                                pane.topology_branch = Some(reference.clone());
                            });
                        },
                    ));
                } else {
                    tracking = tracking.child(inline_branch(upstream_label, upstream_role));
                }
                path_body = path_body.child(tracking);
            }
            let mut detail = view()
                .flex_col()
                .gap(px(space::LG))
                .p(px(space::LG))
                .min_w(px(0.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::SM))
                        .min_w(px(0.0))
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap(px(space::SM))
                                .child(octarium_ui_kit::badge::dot(move || role))
                                .child(
                                    text(name)
                                        .min_w(px(0.0))
                                        .truncate()
                                        .modern_type(style::typography::HEADING)
                                        .text_color(style::color(ColorRole::Text)),
                                )
                                .child(when(
                                    move || current && !is_baseline,
                                    move || {
                                        labels::status_chip(
                                            move || tr(copy, MessageId::GitHeadTag),
                                            BadgeTone::Accent,
                                        )
                                    },
                                ))
                                .child(labels::status_chip(move || tr(copy, state), tone)),
                        )
                        .child(style::toolbar_copy_action(
                            dimension::GIT_TOOLBAR_ICON,
                            move || tr(copy, MessageId::GitCopyBranch),
                            move || {
                                drop(nsh_core::element::set_clipboard_text(copy_name.clone()));
                                true
                            },
                        ))
                        .child(
                            icon_action("git-branch", copy, MessageId::GitTopologyFilter)
                                .bg(style::tint(ColorRole::Accent, 0.14))
                                .on_press({
                                    let pane = pane.clone();
                                    move || {
                                        let reference = reference.clone();
                                        pane.update(|pane| {
                                            pane.graph_filter.branch = Some(reference.clone());
                                            pane.view = GitPaneView::Graph;
                                        });
                                    }
                                }),
                        ),
                )
                .child(section(copy, MessageId::GitTopologyPath, path_body));
            let merged = is_merged(node);
            let equal = is_equal(node) && !is_baseline;
            if let Some(base) = &node.base
                && !merged
                && !equal
            {
                let base_target = target(&obs, base.clone(), None);
                let oid = head::short_oid(&base.oid).to_owned();
                let subject = base.subject.clone();
                let open_base = navigate.clone();
                let (ahead, behind) = match (node.ahead, node.behind) {
                    (Some(ahead), Some(behind)) => (ahead, behind),
                    _ => (0, 0),
                };
                let summary = surface()
                    .flex_col()
                    .gap(px(space::SM))
                    .p(px(space::MD))
                    .hover(|s| s.bg(style::color(ColorRole::Hover)))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::SM))
                            .min_w(px(0.0))
                            .child(octarium_ui_kit::badge::icon_circle(
                                "git-branch",
                                BadgeTone::Neutral,
                                dimension::COMPACT_CONTROL_HEIGHT,
                                dimension::COMPACT_ICON,
                            ))
                            .child(
                                view()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap(px(space::XXS))
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap(px(space::XS))
                                            .min_w(px(0.0))
                                            .child(
                                                text(move || tr(copy, MessageId::GitTopologyBase))
                                                    .modern_secondary(),
                                            )
                                            .child(
                                                text(oid)
                                                    .modern_type(style::typography::CODE)
                                                    .font_family("monospace")
                                                    .tabular_nums()
                                                    .text_color(style::color(ColorRole::Text)),
                                            ),
                                    )
                                    .child(
                                        text(subject).min_w(px(0.0)).truncate().modern_secondary(),
                                    ),
                            )
                            .child(jump_icon()),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_end()
                            .gap(px(space::XL))
                            .min_w(px(0.0))
                            .child(divergence_metric(
                                copy,
                                MessageId::GitTopologyAhead,
                                ahead,
                                "arrow-up",
                                ColorRole::Success,
                            ))
                            .child(divergence_metric(
                                copy,
                                MessageId::GitTopologyBehind,
                                behind,
                                "arrow-down",
                                ColorRole::Warning,
                            )),
                    )
                    .child(divergence_meter(ahead, behind, None, 6.0));
                detail = detail.child(
                    read_button()
                        .w_full()
                        .p(px(0.0))
                        .justify_start()
                        .on_press(move || open_base(base_target.clone()))
                        .child(summary),
                );
            }
            for worktree in obs.value.worktrees.iter().filter(|w| {
                w.branch.as_deref() == Some(node.branch.reference.as_str())
                    && !w.bare
                    && !w.detached
            }) {
                let path = worktree.path.clone();
                let label = path.to_string_lossy().into_owned();
                let open_worktree = open_worktree.clone();
                let current = worktree.exists && worktree.prunable.is_none();
                let destination = computed(move || current);
                detail = detail.child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::XS))
                        .px(px(space::SM))
                        .py(px(space::XS))
                        .bg(style::wash_surface())
                        .rounded(px(style::shape::CONTROL))
                        .border(px(dimension::BORDER))
                        .border_color(style::line_border())
                        .child(
                            style::icon("worktree")
                                .flex_none()
                                .text_color(style::color(ColorRole::Quiet)),
                        )
                        .child(
                            text(label)
                                .modern_secondary()
                                .min_w(px(0.0))
                                .flex_1()
                                .truncate(),
                        )
                        .child(when(
                            move || destination.get(),
                            move || {
                                let open_worktree = open_worktree.clone();
                                let path = path.clone();
                                icon_action(
                                    "external-link",
                                    copy,
                                    MessageId::GitOpenLinkedWorkspace,
                                )
                                .on_press(move || open_worktree(&path))
                            },
                        )),
                );
            }
            let navigate_row = if wide.get() {
                let pane = pane.clone();
                Rc::new(move |target| pane.select_commit(target)) as Rc<dyn Fn(GitCommitTarget)>
            } else {
                navigate.clone()
            };
            let selected = computed({
                let pane = pane.clone();
                move || pane.state().selected.map(|t| t.commit.oid)
            });
            let on_load = scroll_older.clone();
            let timeline_list = list(
                move || timeline_rows.with(Vec::len),
                move |position| {
                    let navigate = navigate_row.clone();
                    let row = computed(move || {
                        timeline_rows.with(|rows| rows.get(position.index()).cloned())
                    });
                    view()
                        .w_full()
                        .min_w(px(0.0))
                        .style_when(
                            move || {
                                wide.get()
                                    && row.with(|item| {
                                        item.as_ref().is_some_and(|item| {
                                            selected.with(|oid| {
                                                oid.as_ref() == Some(&item.target.commit.oid)
                                            })
                                        })
                                    })
                            },
                            |s| s.bg(style::color(ColorRole::Selection)),
                        )
                        .child(dynamic(move || {
                            let Some(item) = row.get() else {
                                return view().into_element();
                            };
                            timeline_row(item, navigate.clone(), copy, role, wide.get())
                                .into_element()
                        }))
                },
            )
            .viewport(ListViewport::Parent)
            .estimated_item_size(px(TIMELINE_ROW_HEIGHT))
            .load_more_threshold(0.8)
            .on_load_more(move || {
                if visible.get_untracked() {
                    on_load(true);
                }
            })
            .key_at(move |index| {
                timeline_rows.with(|rows| {
                    rows.get(index)
                        .map(|item| item.target.commit.oid.clone())
                        .unwrap_or_default()
                })
            })
            .w_full()
            .min_w(px(0.0));
            let retry_footer = retry_older.clone();
            let footer = view()
                .flex_row()
                .items_center()
                .justify_center()
                .gap(px(space::XS))
                .w_full()
                .py(px(space::SM))
                .child(when(
                    move || model.with(|m| m.loading) && timeline_next.get().is_some(),
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::XS))
                            .child(octarium_ui_kit::surface::spinner(dimension::COMPACT_ICON))
                            .child(
                                text(move || tr(copy, MessageId::GitLoadingOlder))
                                    .modern_secondary(),
                            )
                    },
                ))
                .child(when(
                    move || {
                        !model.with(|m| m.loading)
                            && timeline_next.get().is_some()
                            && model.with(|m| m.timeline_error.is_some())
                    },
                    move || {
                        let retry = retry_footer.clone();
                        read_button()
                            .w(auto())
                            .min_w(px(0.0))
                            .on_press(move || retry(false))
                            .child(
                                text(move || tr(copy, MessageId::GitLoadOlder)).modern_secondary(),
                            )
                    },
                ));
            let timeline_list = timeline_list.footer(footer);
            let timeline_body = view()
                .flex_col()
                .gap(px(space::SM))
                .min_w(px(0.0))
                .child(when(
                    move || !timeline_loaded.get() && model.with(|m| m.loading),
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::XS))
                            .child(octarium_ui_kit::surface::spinner(dimension::COMPACT_ICON))
                            .child(
                                text(move || tr(copy, MessageId::GitLoadingOlder))
                                    .modern_secondary(),
                            )
                    },
                ))
                .child(timeline_list);
            if wide.get() {
                let jump = navigate.clone();
                let tip = target(&obs, node.tip.clone(), None);
                let selection = pane.clone();
                return Some(
                    view()
                        .flex_col()
                        .min_w(px(0.))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .h(px(42.))
                                .px(px(space::MD))
                                .border_b(px(dimension::BORDER))
                                .border_color(style::line_border())
                                .child(
                                    text(branch_name(&node.branch.reference))
                                        .truncate()
                                        .flex_1(),
                                )
                                .child(
                                    text(move || tr(copy, MessageId::GitTileLinear))
                                        .modern_secondary(),
                                )
                                .child(
                                    icon_action("chevron-right", copy, MessageId::GitViewLog)
                                        .on_press(move || {
                                            jump(
                                                selection
                                                    .state()
                                                    .selected
                                                    .unwrap_or_else(|| tip.clone()),
                                            )
                                        }),
                                ),
                        )
                        .child(timeline_body),
                );
            }
            detail = detail.child(section(copy, MessageId::GitTopologyTimeline, timeline_body));
            if let Some(base) = &node.base
                && !merged
                && !equal
                && node.ahead.is_some_and(|ahead| ahead > 0)
            {
                let cumulative = target(&obs, node.tip.clone(), Some(base.oid.clone()));
                let open_range = navigate.clone();
                detail = detail.child(section(
                    copy,
                    MessageId::GitTopologyChanges,
                    surface().child(
                        jump_row()
                            .w_full()
                            .on_press(move || open_range(cumulative.clone()))
                            .child(
                                style::icon("file")
                                    .size(px(dimension::COMPACT_ICON))
                                    .flex_none()
                                    .text_color(style::color(ColorRole::Quiet)),
                            )
                            .child(
                                text(move || tr(copy, MessageId::GitTopologyCompare))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .modern_secondary(),
                            )
                            .child(jump_icon()),
                    ),
                ));
            }
            Some(detail)
        })
    };
    let waiting =
        computed(move || entries.get().is_none() && model.with(|m| m.topology_error.is_none()));
    let waiting_rail = waiting;
    view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .style_when(move || !visible.get(), |s| s.hidden())
        .child(
            view()
                .relative()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .overflow_hidden()
                .on_layout(move |frame: &Bounds<Points>| {
                    if rail_size.get_untracked() != frame.size {
                        rail_size.set(frame.size);
                    }
                })
                .child(
                    view()
                        .test_id("git-topology-rail")
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .style_when(
                            move || !wide.get(),
                            |s| {
                                s.border_r(px(dimension::BORDER))
                                    .border_color(style::line_border())
                                    .bottom(px(0.))
                                    .w(move || px(split.get().bounds[0]))
                            },
                        )
                        .style_when(
                            move || wide.get(),
                            |s| {
                                s.border_b(px(dimension::BORDER))
                                    .border_color(style::line_border())
                                    .right(px(0.))
                                    .h(move || px(split.get().bounds[1]))
                            },
                        )
                        .overflow_hidden()
                        .flex_col()
                        .bg(style::color(ColorRole::Pane))
                        .child(when(
                            move || !wide.get(),
                            move || rail_heading(copy, refreshing, visible, reload),
                        ))
                        .child(when(
                            move || wide.get(),
                            move || {
                                view()
                                    .flex_row()
                                    .items_center()
                                    .flex_none()
                                    .h(px(44.))
                                    .px(px(space::MD))
                                    .child(
                                        text(move || tr(copy, MessageId::GitLocalBranches))
                                            .modern_type(style::typography::TAB)
                                            .flex_1(),
                                    )
                                    .child(
                                        text(move || tr(copy, MessageId::GitTimelineDirection))
                                            .modern_secondary(),
                                    )
                            },
                        ))
                        .child(when(
                            move || limited.get(),
                            move || {
                                octarium_ui_kit::surface::pane_notice(
                                    ColorRole::Warning,
                                    move || tr(copy, MessageId::GitTopologyLimited),
                                )
                            },
                        ))
                        .child(
                            style::quiet_scroll()
                                .test_id("git-topology-branches")
                                .flex_1()
                                .min_h(px(0.0))
                                .child(when(
                                    move || waiting_rail.get(),
                                    move || {
                                        octarium_ui_kit::surface::loading_state(move || {
                                            tr(copy, MessageId::GitLoading)
                                        })
                                    },
                                ))
                                .child(branch_list),
                        ),
                )
                .child(
                    view()
                        .absolute()
                        .left(move || {
                            px(if wide.get() {
                                0.
                            } else {
                                let b = split.get().bounds;
                                b[0] + b[2]
                            })
                        })
                        .right(px(0.))
                        .top(move || {
                            px(if wide.get() {
                                let b = split.get().bounds;
                                b[1] + b[3]
                            } else {
                                0.
                            })
                        })
                        .bottom(px(0.0))
                        .overflow_hidden()
                        .child(
                            style::quiet_scroll()
                                .test_id("git-topology-detail-scroll")
                                .flex_1()
                                .min_h(px(0.0))
                                .child(when(
                                    move || waiting.get(),
                                    move || {
                                        octarium_ui_kit::surface::loading_state(move || {
                                            tr(copy, MessageId::GitLoading)
                                        })
                                    },
                                ))
                                .child(details),
                        ),
                )
                .child(dynamic(move || {
                    let hit = computed(move || {
                        let mut hit = split.get();
                        if wide.get() {
                            hit.bounds[1] -= 1.;
                            hit.bounds[3] = 3.;
                        } else {
                            hit.bounds[0] -= 1.5;
                            hit.bounds[2] = 4.;
                        }
                        hit
                    });
                    Some(octarium_ui_surface::frame::hairline_splitter(
                        if wide.get() {
                            nsh_core::geometry::Axis::Vertical
                        } else {
                            nsh_core::geometry::Axis::Horizontal
                        },
                        hit,
                        blocked,
                        move || tr(copy, MessageId::WorkspaceResizePane),
                        {
                            let pane = pane.clone();
                            move || pane.update(|pane| pane.topology_rail_ratio = None)
                        },
                        {
                            let pane = pane.clone();
                            move |ratio| {
                                pane.update(|pane| pane.topology_rail_ratio = Some(ratio));
                            }
                        },
                    ))
                })),
        )
}

/// Place samples in commit-time order. Only a reported fork connects two lanes.
fn branch_map(
    nodes: &[&GitBranchNode],
    pane: GitPaneBinding,
    active: Memo<Option<String>>,
) -> View {
    use nsh_core::element::{Painter, canvas};
    const ROW: f32 = 42.;
    let mut times = nodes
        .iter()
        .flat_map(|n| n.commits.iter().chain(&n.base).chain([&n.tip]))
        .map(|commit| commit.committed_at)
        .collect::<Vec<_>>();
    times.sort_unstable();
    times.dedup();
    let fraction = |date| {
        times.partition_point(|&t| t < date) as f32 / times.len().saturating_sub(1).max(1) as f32
    };
    let width = signal(0_f32);
    let mut names = view()
        .flex_col()
        .w(relative(0.25))
        .min_w(px(110.))
        .flex_none();
    let mut lanes = Vec::new();
    for node in nodes {
        let reference = node.branch.reference.clone();
        let label = branch_name(&reference);
        let selected = computed({
            let reference = reference.clone();
            move || active.get().as_ref() == Some(&reference)
        });
        let select = pane.clone();
        names = names.child(
            view().flex_col().justify_center().h(px(ROW)).child(
                jump_row()
                    .w_full()
                    .style_when(
                        move || selected.get(),
                        |s| s.bg(style::color(ColorRole::Selection)),
                    )
                    .on_press(move || {
                        select.update(|s| s.topology_branch = Some(reference.clone()))
                    })
                    .child(text(label).truncate().flex_1()),
            ),
        );
        let parent = node
            .parent
            .as_ref()
            .and_then(|name| nodes.iter().position(|n| n.branch.reference == *name));
        let fork = parent
            .zip(node.base.as_ref())
            .map(|(p, base)| (p, fraction(base.committed_at)))
            .or_else(|| {
                let first = nodes.first()?;
                if first.branch.reference == node.branch.reference {
                    return None;
                }
                node.commits
                    .iter()
                    .filter(|c| first.commits.iter().any(|other| other.oid == c.oid))
                    .max_by_key(|c| c.committed_at)
                    .map(|c| (0, fraction(c.committed_at)))
            });
        let mut dots = node
            .commits
            .iter()
            .filter(|c| fork.is_none_or(|(_, t)| fraction(c.committed_at) > t))
            .chain([&node.tip])
            .map(|c| (fraction(c.committed_at), c.parents.len() > 1))
            .collect::<Vec<_>>();
        dots.sort_by(|a, b| a.0.total_cmp(&b.0));
        dots.dedup();
        if dots.len() > 10 {
            let last = dots.len() - 1;
            dots = (0..10).map(|i| dots[i * last / 9]).collect();
        }
        lanes.push((fork, dots, selected));
    }
    let height = ROW * lanes.len() as f32;
    view()
        .test_id("git-branch-map")
        .flex_row()
        .px(px(space::MD))
        .min_w(px(0.))
        .child(names)
        .child(
            view()
                .flex_1()
                .min_w(px(0.))
                .on_layout(move |b: &Bounds<Points>| width.set(b.size.width.0))
                .child(
                    canvas(move || {
                        let w = (width.get() - 24.).max(0.);
                        let x = |position: f32| 12. + w * position;
                        let y = |index: usize| ROW * (index as f32 + 0.5);
                        let mut paint = Painter::new().line_width(2.);
                        for (i, (fork, dots, selected)) in lanes.iter().enumerate() {
                            let color: AdaptiveColor = style::color(style::git_lane(i)).into();
                            let ink = if dark() { color.dark } else { color.light };
                            let start = x(dots[0].0);
                            let end = x(dots[dots.len() - 1].0);
                            paint = paint.stroke_color(ink).fill_color(ink).begin_path();
                            if let Some((p, t)) = fork {
                                let mid = (x(*t) + start) * 0.5;
                                paint = paint.move_to(x(*t), y(*p)).bezier_curve_to(
                                    Point::new(px(mid), px(y(*p))),
                                    Point::new(px(mid), px(y(i))),
                                    Point::new(px(start), px(y(i))),
                                );
                            } else {
                                paint = paint.move_to(start, y(i));
                            }
                            paint = paint.line_to(end, y(i)).stroke();
                            for &(t, merge) in dots {
                                paint = paint.begin_path().arc(
                                    x(t),
                                    y(i),
                                    4.,
                                    0.,
                                    std::f32::consts::TAU,
                                );
                                paint = if merge { paint.stroke() } else { paint.fill() };
                            }
                            if selected.get() {
                                paint = paint
                                    .begin_path()
                                    .arc(end, y(i), 7., 0., std::f32::consts::TAU)
                                    .stroke();
                            }
                        }
                        paint
                    })
                    .w_full()
                    .h(px(height)),
                ),
        )
}

fn rail_heading(
    copy: GitCopy,
    refreshing: Memo<bool>,
    visible: Memo<bool>,
    reload: Signal<u64>,
) -> View {
    view()
        .test_id("git-topology-rail-heading")
        .flex_col()
        .flex_none()
        .gap(px(space::XXS))
        .p(px(space::MD))
        .border_b(px(dimension::BORDER))
        .border_color(style::line_border())
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::SM))
                .min_w(px(0.0))
                .child(
                    text(move || tr(copy, MessageId::GitTopologyTitle))
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .modern_type(style::typography::TAB)
                        .text_color(style::color(ColorRole::Text)),
                )
                .child(when(
                    move || refreshing.get(),
                    move || {
                        view()
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .gap(px(space::XS))
                            .child(octarium_ui_kit::surface::spinner(dimension::COMPACT_ICON))
                            .child(
                                text(move || tr(copy, MessageId::GitTopologySyncing))
                                    .modern_secondary(),
                            )
                    },
                ))
                .child(when(
                    move || visible.get(),
                    move || {
                        icon_action("refresh-cw", copy, MessageId::GitRefresh)
                            .on_press(move || reload.update(|n| *n = n.wrapping_add(1)))
                    },
                )),
        )
        .child(text(move || tr(copy, MessageId::GitTopologyDescription)).modern_secondary())
}

fn section(copy: GitCopy, title: MessageId, body: View) -> View {
    view()
        .flex_col()
        .min_w(px(0.0))
        .gap(px(space::SM))
        .child(heading(copy, title))
        .child(body)
}

fn jump_row() -> nsh_base::ButtonElement {
    read_button()
        .min_w(px(0.0))
        .justify_start()
        .gap(px(space::SM))
        .px(px(space::SM))
        .py(px(space::SM))
}

fn jump_icon() -> impl IntoElement {
    style::icon("external-link")
        .size(px(dimension::COMPACT_ICON))
        .flex_none()
        .text_color(style::color(ColorRole::Quiet))
}

/// A branch ref inside a card: tint dot and name, shrinking with an ellipsis
/// instead of pushing the card wider than the rail.
fn inline_branch(label: String, role: ColorRole) -> View {
    view()
        .flex_row()
        .items_center()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .gap(px(space::XXS))
        .child(octarium_ui_kit::badge::dot(move || role))
        .child(
            text(label)
                .min_w(px(0.0))
                .truncate()
                .modern_type(style::typography::CODE)
                .font_family("monospace")
                .text_color(style::color(role)),
        )
}

/// Ancestor columns and the parent's elbow. Every column carries its branch
/// tint, so a card's ancestry is readable from the lines leading to it.
fn branch_guides(path: &[&GitBranchNode]) -> View {
    let depth = path.len().saturating_sub(1).min(MAX_DEPTH);
    let mut guides = view().flex_none().relative().h_full();
    if depth == 0 {
        return guides.w(px(space::XS));
    }
    guides = guides.w(px(depth as f32 * INDENT));
    for (level, entry) in path.iter().take(depth).enumerate() {
        let role = labels::branch_role(&entry.branch.reference);
        guides = guides.child(
            view()
                .absolute()
                .left(px(level as f32 * INDENT + INDENT * 0.5))
                .top(px(0.0))
                .bottom(px(0.0))
                .w(px(dimension::BORDER))
                .bg(style::tint(role, 0.42)),
        );
    }
    let parent_role = labels::branch_role(&path[depth - 1].branch.reference);
    guides.child(
        view()
            .absolute()
            .left(px((depth - 1) as f32 * INDENT + INDENT * 0.5))
            .top(px(ELBOW))
            .w(px(INDENT * 0.5))
            .h(px(dimension::BORDER))
            .bg(style::tint(parent_role, 0.72)),
    )
}

fn divergence_metric(
    copy: GitCopy,
    label: MessageId,
    count: u64,
    icon: &str,
    tone: ColorRole,
) -> View {
    view()
        .flex_col()
        .flex_none()
        .gap(px(space::XXS))
        .child(text(move || tr(copy, label)).modern_secondary())
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(space::XS))
                .child(
                    style::icon(icon)
                        .size(px(dimension::COMPACT_ICON))
                        .flex_none()
                        .text_color(style::color(tone)),
                )
                .child(
                    text(count.to_string())
                        .modern_type(style::typography::CODE)
                        .tabular_nums()
                        .text_color(style::color(tone)),
                ),
        )
}

fn divergence(ahead: u64, behind: u64) -> View {
    view()
        .flex_row()
        .flex_none()
        .items_center()
        .flex_wrap()
        .gap(px(space::XS))
        .child(divergence_count("arrow-up", ahead, ColorRole::Success))
        .child(divergence_count("arrow-down", behind, ColorRole::Warning))
        .child(divergence_meter(ahead, behind, Some(44.0), 5.0))
}

fn divergence_count(icon: &str, count: u64, tone: ColorRole) -> View {
    view()
        .flex_row()
        .flex_none()
        .items_center()
        .child(
            style::icon(icon)
                .size(px(10.0))
                .flex_none()
                .text_color(style::color(tone)),
        )
        .child(
            text(count.to_string())
                .modern_secondary()
                .tabular_nums()
                .text_color(style::color(tone)),
        )
}

/// A wide meter reads the same relationship as the compact rail version: the
/// green share is ahead of the base, the amber share behind it.
fn divergence_meter(ahead: u64, behind: u64, width: Option<f32>, height: f32) -> View {
    let total = ahead.saturating_add(behind);
    let share = match (total, ahead, behind) {
        (0, _, _) | (_, 0, _) => 0.0,
        (_, _, 0) => 1.0,
        (total, ahead, _) => (ahead as f64 / total as f64) as f32,
    };
    let bar = match width {
        Some(width) => view().w(px(width)),
        None => view().w_full(),
    };
    bar.flex_row()
        .flex_none()
        .h(px(height))
        .rounded_full()
        .overflow_hidden()
        .bg(style::tile_surface())
        .child(
            view()
                .h_full()
                .w(relative(share))
                .bg(style::color(ColorRole::Success)),
        )
        .child(
            view()
                .h_full()
                .flex_1()
                .bg(style::color(ColorRole::Warning)),
        )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TimelineMark {
    Tip,
    Commit,
    Fork,
}

fn timeline_row(
    item: TimelineItem,
    open: Rc<dyn Fn(GitCommitTarget)>,
    copy: GitCopy,
    role: ColorRole,
    wide: bool,
) -> View {
    let TimelineItem {
        target,
        mark,
        first,
        last,
    } = item;
    let title = target.commit.subject.clone();
    let meta = target.commit.clone();
    let hash = head::short_oid(&meta.oid);
    let fork = mark == TimelineMark::Fork;
    let tip = mark == TimelineMark::Tip;
    let line = style::tint(role, 0.46);
    let (dot, inset, border) = match mark {
        TimelineMark::Tip => (9.0, 3.5, dimension::BORDER),
        TimelineMark::Commit => (7.0, 4.5, dimension::BORDER),
        TimelineMark::Fork => (11.0, 2.5, 2.0),
    };
    view()
        .flex_row()
        .items_stretch()
        .w_full()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .child(
            view()
                .relative()
                .flex_none()
                .w(px(space::LG))
                .h(px(TIMELINE_ROW_HEIGHT))
                .child(when(
                    move || !first,
                    move || {
                        view()
                            .absolute()
                            .top(px(0.0))
                            .left(px(7.5))
                            .w(px(dimension::BORDER))
                            .h(px(TIMELINE_ROW_HEIGHT / 2.0))
                            .bg(line)
                    },
                ))
                .child(when(
                    move || !last,
                    move || {
                        view()
                            .absolute()
                            .top(px(TIMELINE_ROW_HEIGHT / 2.0))
                            .bottom(px(0.0))
                            .left(px(7.5))
                            .w(px(dimension::BORDER))
                            .bg(line)
                    },
                ))
                .child(
                    view()
                        .absolute()
                        .top(px(TIMELINE_ROW_HEIGHT / 2.0 - dot / 2.0))
                        .left(px(inset))
                        .size(px(dot))
                        .rounded_full()
                        .bg(style::color(if tip { role } else { ColorRole::Pane }))
                        .border(px(border))
                        .border_color(style::color(role)),
                ),
        )
        .child(
            jump_row()
                .flex_1()
                .rounded(px(style::shape::CONTROL))
                .style_when(move || fork, |s| s.bg(style::tile_surface()))
                .on_press(move || open(target.clone()))
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(space::XXS))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap(px(space::XS))
                                .child(when(
                                    move || fork,
                                    move || {
                                        labels::status_chip(
                                            move || tr(copy, MessageId::GitTopologyFork),
                                            BadgeTone::Neutral,
                                        )
                                    },
                                ))
                                .child(when(
                                    move || tip,
                                    move || {
                                        labels::status_chip(
                                            move || tr(copy, MessageId::GitTopologyTip),
                                            BadgeTone::Accent,
                                        )
                                    },
                                ))
                                .child(
                                    text(title)
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate()
                                        .text_color(style::color(ColorRole::Text)),
                                ),
                        )
                        .child(
                            text(move || {
                                if !wide {
                                    return head::commit_meta(
                                        copy,
                                        &meta.oid,
                                        &meta.author,
                                        meta.committed_at,
                                    );
                                }
                                format!(
                                    "{} · {}",
                                    meta.author,
                                    head::commit_time(copy, meta.committed_at)
                                )
                            })
                            .min_w(px(0.0))
                            .truncate()
                            .modern_secondary()
                            .tabular_nums(),
                        ),
                )
                .child(
                    text(hash)
                        .modern_secondary()
                        .tabular_nums()
                        .style_when(move || !wide, |s| s.hidden()),
                )
                .child(when(move || fork, jump_icon)),
        )
}
