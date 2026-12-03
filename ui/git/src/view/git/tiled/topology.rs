//! The branch tree and its immutable merge-base comparisons.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::git::{
    GitBranchNode, GitBranchTopology, GitCommit, GitCommitTarget, GitGraphQuery, GitObservation,
};
use octarium_i18n::message::MessageId;
use octarium_ui_component::badge::BadgeTone;
use octarium_ui_theme::style::{self, ColorRole, ModernStyled, dimension, space};

use super::{
    GitCopy, GitModel, GitTile, TileControls, branch_name, head, icon_action, labels, read_button,
    tr,
};
use crate::reader::GitAction;

/// The branch rail starts at this width and never shrinks below the minimum
/// while the pane still has room for a detail beside it.
const RAIL_DEFAULT: f32 = 310.0;
const RAIL_MIN: f32 = 180.0;

pub(super) fn query() -> GitAction {
    GitAction::Graph(GitGraphQuery {
        filter: Default::default(),
        limit: 100,
        cursor: None,
        topology: true,
    })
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

fn status(node: &GitBranchNode, baseline: bool) -> (MessageId, BadgeTone) {
    match (baseline, node.branch.current, node.ahead, node.behind) {
        (true, true, _, _) => (MessageId::GitTopologyBaselineHead, BadgeTone::Accent),
        (true, false, _, _) => (MessageId::GitTopologyBaseline, BadgeTone::Accent),
        (_, _, None, _) => (MessageId::GitTopologyUnrelated, BadgeTone::Neutral),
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
        .border_color(style::color(ColorRole::SoftBorder))
        .bg(style::color(ColorRole::Chrome))
}

fn heading(copy: GitCopy, id: MessageId) -> impl IntoElement {
    text(move || tr(copy, id))
        .modern_type(style::typography::TAB)
        .text_color(style::color(ColorRole::Text))
}

pub(super) fn panel<M: GitModel>(
    model: Signal<M>,
    tile: Memo<Option<GitTile>>,
    visible: Signal<bool>,
    controls: TileControls,
    graph_branch: Signal<Option<String>>,
    copy: GitCopy,
) -> impl IntoElement {
    let selected = signal(None::<String>);
    let entries = computed(move || model.with(|m| m.git().topology.clone()));
    let active_branch = computed(move || {
        let obs = entries.get()?;
        selected
            .get()
            .filter(|name| obs.value.nodes.iter().any(|n| &n.branch.reference == name))
            .or_else(|| obs.value.baseline.clone())
    });
    // The branch rail and its detail form one resizable split; the ratio is the
    // reader's choice until the pane is too narrow to honour it.
    let rail_size = signal(Size::new(Points(0.0), Points(0.0)));

    let rail_ratio = signal(None::<f32>);
    let blocked = computed(move || model.with(|m| m.composing()));
    let split = computed(move || {
        let size = rail_size.get();
        let seam = if size.width.0 > 0.0 {
            dimension::RESIZE_HANDLE.min(size.width.0)
        } else {
            0.0
        };
        let available = (size.width.0 - seam).max(0.0);
        let min = RAIL_MIN.min(available * 0.5);
        let default = (RAIL_DEFAULT / available.max(1.0)).clamp(0.25, 0.75);
        let rail = (available * rail_ratio.get().unwrap_or(default)).clamp(min, available - min);
        octarium_ui_surface::dock::splitter::SplitterLayout {
            bounds: [rail, 0.0, seam, size.height.0],
            available,
            ratio: rail / available.max(1.0),
        }
    });
    let open = controls.open;
    let lookup = controls.worktree_workspace;
    let open_workspace = controls.open_workspace;
    let navigate: Rc<dyn Fn(GitCommitTarget)> = Rc::new(move |target| {
        if let Some(tile) = tile.get_untracked() {
            open(tile.scope, Some(target));
        }
    });
    let list =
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
            let mut tree = view().flex_col().gap(px(space::SM)).p(px(space::MD));
            for node in rows {
                let reference = node.branch.reference.clone();
                let role = labels::branch_role(&reference);
                let is_baseline = baseline == Some(reference.as_str());
                let chosen = {
                    let reference = reference.clone();
                    computed(move || active_branch.with(|name| name.as_ref() == Some(&reference)))
                };
                let (state, tone) = status(node, is_baseline);
                let depth = ancestry(&obs.value, node).len().saturating_sub(1);
                let (revision, oid) = node
                    .base
                    .as_ref()
                    .map_or((MessageId::GitTopologyTip, node.tip.oid.as_str()), |base| {
                        (MessageId::GitTopologyBase, base.oid.as_str())
                    });
                let oid = head::short_oid(oid).to_owned();
                let mut card = surface()
                    .flex_col()
                    .gap(px(space::XS))
                    .w_full()
                    .p(px(space::SM))
                    .bg(move || {
                        style::color(if chosen.get() {
                            ColorRole::Raised
                        } else {
                            ColorRole::Chrome
                        })
                    })
                    .border_color(move || {
                        if chosen.get() {
                            style::tint(role, 0.52)
                        } else {
                            style::color(ColorRole::SoftBorder)
                        }
                    })
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(space::XS))
                            .min_w(px(0.0))
                            .child(octarium_ui_component::badge::dot(move || role))
                            .child(
                                text(branch_name(&reference))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .modern_type(style::typography::CODE)
                                    .font_family("monospace")
                                    .text_color(style::color(ColorRole::Text)),
                            )
                            .child(labels::status_chip(move || tr(copy, state), tone)),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .flex_wrap()
                            .justify_between()
                            .gap(px(space::XS))
                            .child(
                                text(move || format!("{} {}", tr(copy, revision), oid))
                                    .modern_secondary()
                                    .tabular_nums(),
                            )
                            .child(
                                node.ahead
                                    .zip(node.behind)
                                    .filter(|_| !is_baseline)
                                    .map(|(ahead, behind)| divergence(ahead, behind)),
                            ),
                    );
                if let Some(upstream) = &node.branch.upstream {
                    let role = labels::branch_role(upstream);
                    let label = branch_name(upstream);
                    card = card.child(
                        view()
                            .flex_row()
                            .child(labels::branch_chip(move || label.clone(), move || role)),
                    );
                }
                if let Some(worktree) = obs.value.worktrees.iter().find(|w| {
                    w.branch.as_deref() == Some(reference.as_str()) && !w.bare && !w.detached
                }) {
                    let name = worktree
                        .path
                        .file_name()
                        .unwrap_or(worktree.path.as_os_str());
                    let label = name.to_string_lossy().into_owned();
                    card = card.child(
                        view().flex_row().min_w(px(0.0)).child(
                            octarium_ui_component::badge::chip(BadgeTone::Neutral)
                                .min_w(px(0.0))
                                .child(
                                    style::icon("worktree")
                                        .size(px(dimension::COMPACT_ICON))
                                        .flex_none(),
                                )
                                .child(text(label).min_w(px(0.0)).truncate().modern_secondary()),
                        ),
                    );
                }
                if node.branch.current && !is_baseline {
                    card = card.child(view().flex_row().child(labels::status_chip(
                        move || tr(copy, MessageId::GitHeadTag),
                        BadgeTone::Accent,
                    )));
                }
                tree = tree.child(
                    view()
                        .flex_row()
                        .items_stretch()
                        .min_w(px(0.0))
                        .child(branch_elbow(depth, role))
                        .child(
                            read_button()
                                .flex_1()
                                .min_w(px(0.0))
                                .p(px(0.0))
                                .justify_start()
                                .on_press(move || selected.set(Some(reference.clone())))
                                .child(card),
                        ),
                );
            }
            Some(tree)
        });
    let details = dynamic(move || {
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
        let (state, tone) = status(node, is_baseline);
        let mut chain = view()
            .flex_row()
            .items_center()
            .gap(px(space::XS))
            .flex_wrap()
            .child(text(move || tr(copy, MessageId::GitTopologyPath)).modern_secondary());
        for (index, entry) in ancestry(&obs.value, node).into_iter().enumerate() {
            if index > 0 {
                chain = chain.child(
                    style::icon("arrow-right")
                        .size(px(dimension::COMPACT_ICON))
                        .text_color(style::color(ColorRole::Quiet)),
                );
            }
            let entry_reference = entry.branch.reference.clone();
            let entry_label = branch_name(&entry_reference);
            chain = chain.child(
                read_button()
                    .min_w(px(0.0))
                    .px(px(0.0))
                    .on_press(move || selected.set(Some(entry_reference.clone())))
                    .child(
                        octarium_ui_component::badge::chip(BadgeTone::Neutral)
                            .min_w(px(0.0))
                            .child(
                                text(entry_label)
                                    .min_w(px(0.0))
                                    .truncate()
                                    .modern_type(style::typography::CODE),
                            ),
                    ),
            );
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
                            .child(octarium_ui_component::badge::dot(move || role))
                            .child(
                                text(name)
                                    .min_w(px(0.0))
                                    .truncate()
                                    .modern_type(style::typography::HEADING)
                                    .text_color(style::color(ColorRole::Text)),
                            )
                            .child(labels::status_chip(move || tr(copy, state), tone)),
                    )
                    .child(
                        icon_action("copy", copy, MessageId::GitCopyBranch).on_press(move || {
                            drop(nsh_core::element::set_clipboard(copy_name.clone()));
                        }),
                    )
                    .child(
                        icon_action("git-branch", copy, MessageId::GitTopologyFilter)
                            .bg(style::tint(ColorRole::Accent, 0.14))
                            .on_press(move || {
                                graph_branch.set(Some(reference.clone()));
                                visible.set(false);
                            }),
                    ),
            )
            .child(chain);
        if let Some(base) = &node.base {
            let base_target = target(&obs, base.clone(), None);
            let oid = head::short_oid(&base.oid).to_owned();
            let open_base = navigate.clone();
            detail = detail.child(
                surface().child(
                    jump_row()
                        .w_full()
                        .on_press(move || open_base(base_target.clone()))
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap(px(space::XS))
                                .child(
                                    text(move || tr(copy, MessageId::GitTopologyBase))
                                        .modern_secondary(),
                                )
                                .child(
                                    text(oid)
                                        .modern_type(style::typography::CODE)
                                        .text_color(style::color(ColorRole::Text)),
                                )
                                .child(
                                    text(base.subject.clone())
                                        .min_w(px(0.0))
                                        .truncate()
                                        .modern_secondary(),
                                ),
                        )
                        .child(jump_icon()),
                ),
            );
        }
        for worktree in obs.value.worktrees.iter().filter(|w| {
            w.branch.as_deref() == Some(node.branch.reference.as_str()) && !w.bare && !w.detached
        }) {
            let workspace = obs.workspace.clone();
            let path = worktree.path.clone();
            let label = path.to_string_lossy().into_owned();
            let lookup = lookup.clone();
            let open_workspace = open_workspace.clone();
            let current = worktree.exists && worktree.prunable.is_none();
            let destination =
                computed(move || current.then(|| lookup(&workspace, &path)).flatten());
            detail = detail.child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(space::XS))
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
                        move || destination.get().is_some(),
                        move || {
                            let open_workspace = open_workspace.clone();
                            icon_action("external-link", copy, MessageId::GitOpenLinkedWorkspace)
                                .on_press(move || {
                                    if tile.get_untracked().is_some()
                                        && let Some(key) = destination.get()
                                    {
                                        open_workspace(key);
                                    }
                                })
                        },
                    )),
            );
        }
        let mut timeline = surface().flex_col().p(px(space::SM));
        let count = node.commits.len();
        if count == 0 && node.base.is_none() {
            timeline = timeline.child(timeline_row(
                target(&obs, node.tip.clone(), None),
                navigate.clone(),
                copy,
                role,
                TimelineMark::Tip,
                true,
                true,
            ));
        }
        for (index, commit) in node.commits.iter().enumerate() {
            let mark = if commit.oid == node.tip.oid {
                TimelineMark::Tip
            } else {
                TimelineMark::Commit
            };
            timeline = timeline.child(timeline_row(
                target(&obs, commit.clone(), None),
                navigate.clone(),
                copy,
                role,
                mark,
                index == 0,
                index + 1 == count && node.base.is_none(),
            ));
        }
        if let Some(base) = &node.base {
            timeline = timeline.child(timeline_row(
                target(&obs, base.clone(), None),
                navigate.clone(),
                copy,
                role,
                TimelineMark::Fork,
                count == 0,
                true,
            ));
        }
        detail = detail.child(section(copy, MessageId::GitTopologyTimeline, timeline));
        if let Some(base) = &node.base {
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
    });
    view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .style_when(move || !visible.get(), |s| s.hidden())
        .child(when(
            move || model.with(|m| m.git().topology_error.is_some()),
            move || {
                text(move || model.with(|m| m.git().topology_error.clone().unwrap_or_default()))
                    .modern_secondary()
                    .p(px(space::SM))
            },
        ))
        .child(when(
            move || entries.with(|obs| obs.as_ref().is_some_and(|obs| obs.value.nodes.is_empty())),
            move || {
                text(move || tr(copy, MessageId::GitNoBranches))
                    .modern_secondary()
                    .p(px(space::SM))
            },
        ))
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
                        .bottom(px(0.0))
                        .w(move || px(split.get().bounds[0]))
                        .overflow_hidden()
                        .flex_col()
                        .bg(style::color(ColorRole::Pane))
                        .child(rail_heading(copy))
                        .child(
                            style::quiet_scroll()
                                .test_id("git-topology-branches")
                                .flex_1()
                                .min_h(px(0.0))
                                .child(list),
                        ),
                )
                .child(
                    view()
                        .absolute()
                        .left(move || {
                            let layout = split.get();
                            px(layout.bounds[0] + layout.bounds[2])
                        })
                        .right(px(0.0))
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .overflow_hidden()
                        .child(style::quiet_scroll().flex_1().min_h(px(0.0)).child(details)),
                )
                .child(octarium_ui_surface::dock::splitter::hairline_splitter(
                    nsh_core::geometry::Axis::Horizontal,
                    split,
                    blocked,
                    move || tr(copy, MessageId::WorkspaceResizePane),
                    move || rail_ratio.set(None),
                    move |ratio| rail_ratio.set(Some(ratio)),
                )),
        )
}

fn rail_heading(copy: GitCopy) -> View {
    view()
        .test_id("git-topology-rail-heading")
        .flex_col()
        .flex_none()
        .gap(px(space::XXS))
        .p(px(space::MD))
        .border_b(px(dimension::BORDER))
        .border_color(style::color(ColorRole::SoftBorder))
        .child(heading(copy, MessageId::GitTopologyTitle))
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

fn branch_elbow(depth: usize, role: ColorRole) -> View {
    const INDENT: f32 = 18.0;
    let depth = depth.min(3) as f32;
    let guide = view().flex_none().relative().w(px(depth * INDENT));
    if depth == 0.0 {
        return guide;
    }
    guide.child(
        view()
            .absolute()
            .top(px(0.0))
            .right(px(space::XXS))
            .w(px(INDENT - space::XXS))
            .h(px(space::XL))
            .rounded(px(style::shape::CONTROL))
            .border_l(px(dimension::BORDER))
            .border_b(px(dimension::BORDER))
            .border_color(style::tint(role, 0.72)),
    )
}

fn divergence(ahead: u64, behind: u64) -> View {
    view()
        .flex_row()
        .flex_none()
        .items_center()
        .gap(px(space::XS))
        .child(
            text(format!("↑{ahead}"))
                .modern_secondary()
                .tabular_nums()
                .text_color(style::color(ColorRole::Success)),
        )
        .child(
            text(format!("↓{behind}"))
                .modern_secondary()
                .tabular_nums()
                .text_color(style::color(ColorRole::Warning)),
        )
        .child(divergence_bar(ahead, behind))
}

fn divergence_bar(ahead: u64, behind: u64) -> View {
    const WIDTH: f32 = 34.0;
    const MIN_SEGMENT: f32 = 2.0;
    let ahead_width = match (ahead, behind) {
        (0, _) => 0.0,
        (_, 0) => WIDTH,
        (ahead, behind) => (WIDTH * (ahead as f64 / (ahead as f64 + behind as f64)) as f32)
            .clamp(MIN_SEGMENT, WIDTH - MIN_SEGMENT),
    };
    let behind_width = if behind == 0 {
        0.0
    } else {
        WIDTH - ahead_width
    };
    view()
        .flex_none()
        .flex_row()
        .w(px(WIDTH))
        .h(px(4.0))
        .rounded_full()
        .overflow_hidden()
        .bg(style::color(ColorRole::SoftBorder))
        .child(
            view()
                .flex_none()
                .h_full()
                .w(px(ahead_width))
                .bg(style::color(ColorRole::Success)),
        )
        .child(
            view()
                .flex_none()
                .h_full()
                .w(px(behind_width))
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
    target: GitCommitTarget,
    open: Rc<dyn Fn(GitCommitTarget)>,
    copy: GitCopy,
    role: ColorRole,
    mark: TimelineMark,
    first: bool,
    last: bool,
) -> impl IntoElement {
    let title = target.commit.subject.clone();
    let meta = target.commit.clone();
    let fork = mark == TimelineMark::Fork;
    let line = style::tint(role, 0.50);
    view()
        .flex_row()
        .items_stretch()
        .gap(px(space::XS))
        .min_w(px(0.0))
        .child(
            view()
                .relative()
                .flex_none()
                .w(px(space::LG))
                .child(when(
                    move || !first,
                    move || {
                        view()
                            .absolute()
                            .top(px(0.0))
                            .left(px(7.0))
                            .w(px(dimension::BORDER))
                            .h(px(15.0))
                            .bg(line)
                    },
                ))
                .child(when(
                    move || !last,
                    move || {
                        view()
                            .absolute()
                            .top(px(15.0))
                            .bottom(px(0.0))
                            .left(px(7.0))
                            .w(px(dimension::BORDER))
                            .bg(line)
                    },
                ))
                .child(
                    view()
                        .absolute()
                        .top(px(11.0))
                        .left(px(3.0))
                        .size(px(9.0))
                        .rounded_full()
                        .bg(style::color(match mark {
                            TimelineMark::Tip => role,
                            _ => ColorRole::Chrome,
                        }))
                        .border(px(if fork { 2.0 } else { dimension::BORDER }))
                        .border_color(style::color(role)),
                ),
        )
        .child(
            jump_row()
                .flex_1()
                .style_when(move || fork, |s| s.bg(style::color(ColorRole::Raised)))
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
                                head::commit_meta(copy, &meta.oid, &meta.author, meta.committed_at)
                            })
                            .min_w(px(0.0))
                            .truncate()
                            .modern_secondary()
                            .tabular_nums(),
                        ),
                )
                .child(when(move || fork, jump_icon)),
        )
}
