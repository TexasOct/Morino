//! Git pane chrome rendered in the frame's native pane header.
//!
//! `leading` contributes the three-way view switcher and its moving 2 pt
//! indicator; `badge` contributes the 22 pt branch and linked-worktree chips.
//! Both read the same pane-width signal so the chrome steps down with the
//! available width instead of squeezing the pane title or native controls.

use std::rc::Rc;

use nsh_base::{SelectEvent, SelectItem, SelectValue};
use nsh_core::{
    LayoutCurve, LayoutTransition,
    element::PointerEvents,
    keymap::{Key, Keystroke, Modifiers},
    prelude::*,
};
use octarium_api::git::GitHead;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    badge,
    button::{ButtonSize, ButtonTone, button},
    design::motion,
    style::{self, ColorRole, ModernStyled, dimension, space, typography, weight},
};

use super::{GitCopy, tr};
use crate::{
    pane::{GitPaneBinding, GitPaneView},
    reader::WorkspaceGitSummary,
};

const NAV_LABEL_BREAKPOINT: f32 = 478.0;
const NAV_TIGHT_BREAKPOINT: f32 = 355.0;
const NAV_SELECT_BREAKPOINT: f32 = 290.0;
const CONTEXT_HIDE_BREAKPOINT: f32 = 585.0;
const CONTEXT_TIGHT_BREAKPOINT: f32 = 665.0;
const WORKTREE_HIDE_BREAKPOINT: f32 = 865.0;
const CHIP_MAX_WIDTH: f32 = 178.0;
const CHIP_TIGHT_WIDTH: f32 = 156.0;

/// Shared inputs for the two header contributions of one Git tile.
#[derive(Clone)]
pub(crate) struct GitHeader {
    pub pane: GitPaneBinding,
    pub copy: GitCopy,
    /// Full pane width measured from the mounted body (0 before first layout).
    pub width: Memo<f32>,
    pub summary: Memo<Option<WorkspaceGitSummary>>,
    pub head: Memo<Option<GitHead>>,
    /// Number of unique changed paths, `None` while unknown.
    pub changed_paths: Memo<Option<usize>>,
    pub connected: Memo<bool>,
    pub link_phase: Memo<octarium_ui_surface::plugin::LinkPhase>,
    pub composing: Memo<bool>,
    pub blocked: Memo<bool>,
    /// Focus this tile's pane through the frame's generic focus command.
    pub activate: Rc<dyn Fn()>,
}

fn view_label(view: GitPaneView, compact: bool, copy: GitCopy) -> String {
    let id = match (view, compact) {
        (GitPaneView::Graph, false) => MessageId::GitViewLog,
        (GitPaneView::Worktree, false) => MessageId::GitViewWorktree,
        (GitPaneView::Topology, false) => MessageId::GitViewTopology,
        (GitPaneView::Graph, true) => MessageId::GitViewLogCompact,
        (GitPaneView::Worktree, true) => MessageId::GitViewWorktreeCompact,
        (GitPaneView::Topology, true) => MessageId::GitViewTopologyCompact,
    };
    tr(copy, id)
}

fn view_id(view: GitPaneView) -> &'static str {
    match view {
        GitPaneView::Graph => "graph",
        GitPaneView::Worktree => "worktree",
        GitPaneView::Topology => "topology",
    }
}

fn view_from_id(id: &str) -> Option<GitPaneView> {
    match id {
        "graph" => Some(GitPaneView::Graph),
        "worktree" => Some(GitPaneView::Worktree),
        "topology" => Some(GitPaneView::Topology),
        _ => None,
    }
}

fn view_index(view: GitPaneView) -> usize {
    match view {
        GitPaneView::Graph => 0,
        GitPaneView::Worktree => 1,
        GitPaneView::Topology => 2,
    }
}

const VIEWS: [GitPaneView; 3] = [
    GitPaneView::Graph,
    GitPaneView::Worktree,
    GitPaneView::Topology,
];

fn workspace_count_label(header: &GitHeader) -> Option<String> {
    let count = header.changed_paths.get()?;
    Some(header.copy.with(|i18n| {
        i18n.borrow_mut().tr(
            MessageId::GitWorkspaceCount,
            &[(
                "count",
                octarium_i18n::message::UiValue::Unsigned(count as u64),
            )],
        )
    }))
}

fn view_accessibility_label(header: &GitHeader, view: GitPaneView) -> String {
    if view == GitPaneView::Worktree
        && let Some(label) = workspace_count_label(header)
    {
        return label;
    }
    let compact = header.width.with(|w| *w > 0.0 && *w < NAV_LABEL_BREAKPOINT);
    view_label(view, compact, header.copy)
}

fn switch_view(header: &GitHeader, view: GitPaneView, focus: bool) {
    if header.blocked.get_untracked() {
        return;
    }
    let previous = header.pane.view();
    if previous != view {
        if !reduce_motion() {
            animate_layout(nsh_core::LayoutAnimation {
                update: Some(LayoutTransition::new(
                    LayoutCurve::FittedSpring {
                        damping_ratio: motion::TAB_INDICATOR_DAMPING,
                    },
                    motion::TAB_INDICATOR_MS,
                )),
                ..nsh_core::LayoutAnimation::default()
            });
        }
        header.pane.update(|pane| pane.view = view);
    }
    // Focus and the view action belong to the same press. While an input
    // method is composing elsewhere, keep the view switch without moving the
    // text-input focus out of the composition.
    if focus && !header.composing.get_untracked() {
        (header.activate)();
    }
}

fn key_switch(header: &GitHeader, event: &nsh_core::keyboard::KeyEvent) {
    let Some(index) = VIEWS.iter().position(|view| *view == header.pane.view()) else {
        return;
    };
    let next = match event.key.as_ref() {
        "ArrowLeft" => index.checked_sub(1).unwrap_or(VIEWS.len() - 1),
        "ArrowRight" => (index + 1) % VIEWS.len(),
        "Home" => 0,
        "End" => VIEWS.len() - 1,
        _ => return,
    };
    if next != index {
        switch_view(header, VIEWS[next], true);
    }
}

fn indicator_inset(width: f32) -> f32 {
    if width < 46.0 { 2.0 } else { 6.0 }
}

pub(crate) fn leading(header: GitHeader) -> AnyElement {
    let current_view = computed({
        let pane = header.pane.clone();
        move || pane.state().view
    });
    let width = header.width;
    let mobile_compact = style::is_mobile_layout;
    let compact = computed(move || {
        let width = width.get();
        mobile_compact() || (width > 0.0 && width < NAV_LABEL_BREAKPOINT)
    });
    let tight = computed(move || {
        let width = width.get();
        !mobile_compact() && width > 0.0 && width < NAV_TIGHT_BREAKPOINT
    });
    let tiny = computed(move || {
        let width = width.get();
        !mobile_compact() && width > 0.0 && width < NAV_SELECT_BREAKPOINT
    });
    let rects = signal([None::<(f32, f32)>; 3]);
    let frame = computed(move || {
        let active = view_index(current_view.get());
        rects.with(|rects| rects.get(active).copied().flatten())
    });
    let nav_ref = element_ref();

    let mut buttons = Vec::new();
    for (index, target) in VIEWS.into_iter().enumerate() {
        let header_for_press = header.clone();
        let selected = computed(move || current_view.get() == target);
        let label = {
            let copy = header.copy;
            move || view_label(target, compact.get(), copy)
        };
        let aria_label = {
            let header = header.clone();
            move || view_accessibility_label(&header, target)
        };
        let count = header.changed_paths;
        let show_count = computed(move || {
            target == GitPaneView::Worktree && !compact.get() && count.get().is_some()
        });
        let count_text = move || count.get().map(|n| n.to_string()).unwrap_or_default();
        let button = button(ButtonTone::Ghost, ButtonSize::Compact)
            .test_id(format!("git-view-{}", view_id(target)).as_str())
            .h(move || px(if mobile_compact() { 42.0 } else { 28.0 }))
            .style_when(mobile_compact, |s| s.flex_1().min_w(px(0.0)))
            .px(move || {
                px(if compact.get() {
                    if tight.get() { 5.0 } else { 7.0 }
                } else {
                    10.0
                })
            })
            .py(px(0.0))
            .gap(px(5.0))
            .rounded(px(6.0))
            .modern_type(typography::TAB)
            .text_color(move || {
                style::color(if selected.get() {
                    ColorRole::Link
                } else {
                    ColorRole::Muted
                })
            })
            .selected(move || selected.get())
            .style_when(move || selected.get(), |s| s.font_weight(weight::EMPHASIS))
            .selected_style(|s| s.bg(AdaptiveColor::TRANSPARENT))
            .hover(|s| {
                s.bg(style::wash_surface())
                    .text_color(style::color(ColorRole::Text))
            })
            .active(|s| s.bg(style::color(ColorRole::Hover)))
            .accessibility_label(move || Some(aria_label().into()))
            .accessibility_state(move || nsh_core::AccessibilityState {
                selected: selected.get(),
                pressed: Some(if selected.get() {
                    nsh_core::Checked::True
                } else {
                    nsh_core::Checked::False
                }),
                ..nsh_core::AccessibilityState::default()
            })
            .on_layout(move |bounds: &Bounds<Points>| {
                let rect = (bounds.origin.x.0, bounds.size.width.0);
                let changed =
                    rects.with_untracked(|rects| rects.get(index).copied() != Some(Some(rect)));
                if changed {
                    rects.update(|rects| {
                        if let Some(slot) = rects.get_mut(index) {
                            *slot = Some(rect);
                        }
                    });
                }
            })
            .on_press(move || switch_view(&header_for_press, target, true))
            .child(text(label).truncate())
            .child(when(
                move || show_count.get(),
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .flex_none()
                        .min_w(px(17.0))
                        .h(px(17.0))
                        .px(px(4.0))
                        .rounded(px(5.0))
                        .style_when(move || selected.get(), |s| s.bg(style::selection_surface()))
                        .style_when(move || !selected.get(), |s| s.bg(style::wash_surface()))
                        .child(
                            text(count_text)
                                .modern_type(typography::SECONDARY)
                                .tabular_nums()
                                .text_color(move || {
                                    style::color(if selected.get() {
                                        ColorRole::Link
                                    } else {
                                        ColorRole::Muted
                                    })
                                }),
                        )
                },
            ));
        buttons.push(button.into_element());
    }

    let nav = view()
        .test_id("git-header-nav")
        .relative()
        .flex_row()
        .style_when(mobile_compact, |s| s.flex_1().min_w(px(0.0)))
        .style_when(move || !mobile_compact(), |s| s.flex_none())
        .items_center()
        .h(move || {
            px(if mobile_compact() {
                dimension::MOBILE_TOUCH
            } else {
                dimension::PANE_HEADER
            })
        })
        .gap(px(2.0))
        .pl(move || {
            px(if mobile_compact() {
                0.0
            } else if tight.get() {
                4.0
            } else {
                10.0
            })
        })
        .pr(move || {
            px(if mobile_compact() {
                0.0
            } else if compact.get() {
                2.0
            } else {
                6.0
            })
        })
        .child(when(
            move || !tight.get() && !mobile_compact(),
            move || {
                view()
                    .flex_none()
                    .w(px(1.0))
                    .h(px(15.0))
                    .mr(px(8.0))
                    .bg(style::line_border())
                    .accessibility_elements_hidden(true)
            },
        ))
        .children(buttons)
        .child(
            view()
                .test_id("git-header-indicator")
                .absolute()
                .bottom(px(0.0))
                .left(move || {
                    px(frame
                        .get()
                        .map_or(0.0, |(start, width)| start + indicator_inset(width)))
                })
                .w(move || {
                    px(frame.get().map_or(0.0, |(_, width)| {
                        (width - indicator_inset(width) * 2.0).max(0.0)
                    }))
                })
                .h(px(2.0))
                .rounded(px(2.0))
                .bg(style::color(ColorRole::Link))
                .pointer_events(PointerEvents::None)
                .accessibility_elements_hidden(true),
        )
        .focusable(true)
        .element_ref(&nav_ref)
        .focus_visible(|s| {
            s.outline(px(2.0))
                .outline_color(style::color(ColorRole::Focus))
        })
        .capture_keys(nsh_core::keyboard::KeyCapture::keys({
            [Key::Left, Key::Right, Key::Home, Key::End].map(|key| Keystroke {
                key,
                modifiers: Modifiers::default(),
            })
        }))
        .on_key_down({
            let header = header.clone();
            move |event: &nsh_core::keyboard::KeyEvent| {
                if !event.default_prevented {
                    return;
                }
                key_switch(&header, event);
            }
        });

    let compact_select = when(move || tiny.get(), {
        let header = header.clone();
        move || {
            let open = signal(false);
            let select_header = header.clone();
            let select_pane = header.pane.clone();
            let select_copy = header.copy;
            let select_width = header.width;
            let text_width = header.width;
            let text_pane = header.pane.clone();
            let text_copy = header.copy;
            style::menu_select(dimension::GIT_GRAPH_FILTER_POPUP)
                .test_id("git-view-select")
                .align(Align::End)
                .items(move || -> Vec<SelectItem> {
                    VIEWS
                        .into_iter()
                        .map(|view| {
                            let compact =
                                select_width.with(|w| *w > 0.0 && *w < NAV_LABEL_BREAKPOINT);
                            SelectItem::new(view_id(view), view_label(view, compact, select_copy))
                        })
                        .collect()
                })
                .value(move || SelectValue::Controlled(Some(view_id(select_pane.view()).into())))
                .accessibility_label(move || Some(tr(select_copy, MessageId::GitViewSwitch).into()))
                .on_open_change(move |event: &SelectEvent| {
                    if let SelectEvent::OpenChange(next, _) = event {
                        open.set(*next);
                    }
                })
                .on_change(move |value: &Option<SharedString>| {
                    if let Some(view) = value.as_deref().and_then(view_from_id) {
                        switch_view(&select_header, view, true);
                    }
                })
                .trigger(
                    super::git_field_frame(
                        view()
                            .flex_row()
                            .items_center()
                            .w_full()
                            .min_w(px(0.0))
                            .gap(px(space::XXS)),
                    )
                    .child(
                        text(move || {
                            let compact =
                                text_width.with(|w| *w > 0.0 && *w < NAV_LABEL_BREAKPOINT);
                            view_label(text_pane.view(), compact, text_copy)
                        })
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate(),
                    )
                    .child(super::git_field_icon("chevron-down")),
                )
        }
    });

    view()
        .flex_row()
        .items_center()
        .style_when(mobile_compact, |s| s.flex_1().min_w(px(0.0)))
        .style_when(move || !mobile_compact(), |s| s.flex_none())
        .min_w(px(0.0))
        .h(move || {
            px(if mobile_compact() {
                dimension::MOBILE_TOUCH
            } else {
                dimension::PANE_HEADER
            })
        })
        .child(
            view()
                .style_when(move || tiny.get(), |s| s.hidden())
                .child(nav),
        )
        .child(compact_select)
        .into_element()
}

pub(crate) fn badge(header: GitHeader) -> AnyElement {
    let width = header.width;
    let hidden = computed(move || {
        let width = width.get();
        style::is_mobile_layout() || (width > 0.0 && width < CONTEXT_HIDE_BREAKPOINT)
    });
    let tight = computed(move || {
        let width = width.get();
        width > 0.0 && width < CONTEXT_TIGHT_BREAKPOINT
    });
    let hide_worktree = computed(move || {
        let width = width.get();
        width > 0.0 && width < WORKTREE_HIDE_BREAKPOINT
    });
    let connected = header.connected;
    let link_phase = header.link_phase;
    let summary = header.summary;
    let head = header.head;
    let copy = header.copy;
    let branch_label = computed(move || {
        if !connected.get() {
            let id = match link_phase.get() {
                octarium_ui_surface::plugin::LinkPhase::Reconnecting => {
                    MessageId::NavigatorHostReconnecting
                }
                octarium_ui_surface::plugin::LinkPhase::Connecting => {
                    MessageId::NavigatorHostConnecting
                }
                _ => MessageId::ShellNotConnected,
            };
            return Some(tr(copy, id));
        }
        let summary = summary.get()?;
        Some(match summary.branch {
            Some(branch) => {
                let unborn = head.get().is_some_and(|head| {
                    head.oid.is_none() && head.branch.as_deref() == Some(branch.as_str())
                });
                if unborn {
                    format!("{branch} · {}", tr(copy, MessageId::GitUnborn))
                } else {
                    branch
                }
            }
            None => tr(copy, MessageId::GitDetached),
        })
    });
    let branch_title = {
        move || {
            let label = branch_label.get().unwrap_or_default();
            format!("{} · {label}", tr(copy, MessageId::GitCurrentBranch))
        }
    };
    let worktree_label = computed(move || {
        if !connected.get() {
            return None;
        }
        let summary = summary.get()?;
        if summary.linked_worktree {
            Some(
                summary
                    .worktree
                    .file_name()
                    .unwrap_or(summary.worktree.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
            )
        } else {
            None
        }
    });
    let no_worktree = computed(move || connected.get() && summary.get().is_none());
    let worktree_title = {
        move || {
            let label = worktree_label
                .get()
                .unwrap_or_else(|| tr(copy, MessageId::GitNoWorktree));
            format!("{} · {label}", tr(copy, MessageId::GitWorktreeChip))
        }
    };
    let chip_width = computed(move || {
        px(if tight.get() {
            CHIP_TIGHT_WIDTH
        } else {
            CHIP_MAX_WIDTH
        })
    });

    view()
        .test_id("git-header-context")
        .flex_row()
        .flex_none()
        .items_center()
        .justify_end()
        .gap(px(5.0))
        .mr(px(6.0))
        .style_when(move || hidden.get(), |s| s.hidden())
        .child(when(
            move || !hidden.get() && branch_label.get().is_some(),
            move || {
                badge::context_chip(
                    "git-branch",
                    "git-header-branch",
                    move || branch_label.get().unwrap_or_default(),
                    branch_title,
                )
                .max_w(move || chip_width.get())
            },
        ))
        .child(when(
            move || !hidden.get() && no_worktree.get(),
            move || {
                badge::context_chip(
                    "git-branch",
                    "git-header-worktree",
                    move || tr(copy, MessageId::GitNoWorktree),
                    worktree_title,
                )
                .max_w(move || chip_width.get())
            },
        ))
        .child(when(
            move || !hidden.get() && worktree_label.get().is_some() && !hide_worktree.get(),
            move || {
                badge::context_chip_accent(
                    "worktree",
                    "git-header-worktree",
                    move || worktree_label.get().unwrap_or_default(),
                    worktree_title,
                )
                .max_w(move || px(140.0))
            },
        ))
        .into_element()
}
