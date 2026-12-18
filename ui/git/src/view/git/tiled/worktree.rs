//! Workspace view: real staged/unstaged/untracked/conflict status grouped in
//! the same tree the Files pane teaches. Selecting a file opens its read-only
//! working-tree comparison in the preview area.

use std::{collections::BTreeSet, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::git::GitChange;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    design::dimension,
    style::{self, ColorRole, ModernStyled, space, typography, weight},
};

use super::super::{changed_file_icon, changes, read_button, status, tr};
use super::{TileContext, icon_action};
use crate::{
    pane::{GitChangeSide, GitWorktreeFile},
    reader::GitAction,
};

pub(super) fn panel(ctx: TileContext, narrow: Memo<bool>) -> AnyElement {
    let pane = ctx.pane.clone();
    let model = ctx.model;
    let copy = ctx.copy;
    let read = ctx.read.clone();
    let blocked = ctx.blocked;
    let reload = ctx.reload;
    let folded = signal(BTreeSet::<String>::new());
    let collapsed_groups = signal(BTreeSet::<&'static str>::new());

    let displayed_repo = computed(move || model.with(|m| m.displayed_repository()));
    let loading = computed(move || model.with(|m| m.loading));
    let status_now = computed(move || model.with(|m| m.displayed_status().cloned()));
    let clean = computed(move || {
        status_now
            .get()
            .is_some_and(|status| status.paths.is_empty())
    });

    let refresh: Rc<dyn Fn()> = {
        let read = read.clone();
        Rc::new(move || {
            if blocked.get_untracked() {
                return;
            }
            read(GitAction::Observe);
        })
    };

    let selected = computed({
        let pane = pane.clone();
        move || pane.state().files.worktree.clone()
    });
    let preview_open = computed({
        let pane = pane.clone();
        move || pane.state().preview_open
    });

    let groups = view()
        .flex_col()
        .gap(px(space::SM))
        .px(px(space::SM))
        .py(px(space::SM))
        .child(when(
            move || clean.get(),
            move || {
                view()
                    .flex_col()
                    .items_center()
                    .gap(px(space::XS))
                    .py(px(space::LG))
                    .child(octarium_ui_kit::badge::icon_circle(
                        "check",
                        octarium_ui_kit::badge::BadgeTone::Success,
                        dimension::CONTROL_HEIGHT,
                        dimension::ICON,
                    ))
                    .child(text(move || tr(copy, MessageId::GitClean)).modern_secondary())
            },
        ))
        .children(status::Group::ALL.map(|group| {
            let pane = pane.clone();
            let rows = computed(move || {
                let Some(status) = status_now.get() else {
                    return Vec::new();
                };
                let entries = status::rows(&status.paths, group);
                let tree = changes::rows_of(
                    entries
                        .into_iter()
                        .map(|row| {
                            (
                                String::from_utf8_lossy(row.path.as_bytes()).into_owned(),
                                row.change,
                                row.lines,
                            )
                        })
                        .collect::<Vec<_>>(),
                    &folded.get(),
                );
                tree.into_iter().map(|row| (group, row)).collect::<Vec<_>>()
            });
            let group_key_name = group_key(group);
            let group_collapsed =
                computed(move || collapsed_groups.with(|set| set.contains(&group_key_name)));
            let count = computed(move || rows.with(Vec::len));
            view()
                .flex_col()
                .min_w(px(0.0))
                .style_when(move || rows.with(Vec::is_empty), |s| s.hidden())
                .child(octarium_ui_kit::row::collapsible_header(
                    move || !group_collapsed.get(),
                    move || {
                        copy.with(|i18n| {
                            i18n.borrow_mut().tr(
                                group.title(),
                                &[(
                                    "count",
                                    octarium_i18n::message::UiValue::Unsigned(count.get() as u64),
                                )],
                            )
                        })
                    },
                    {
                        move || {
                            collapsed_groups.update(|set| {
                                if !set.remove(&group_key_name) {
                                    set.insert(group_key_name);
                                }
                            });
                        }
                    },
                ))
                .child(
                    view()
                        .flex_col()
                        .min_w(px(0.0))
                        .style_when(move || group_collapsed.get(), |s| s.hidden())
                        .child(each(
                            move || rows.get(),
                            |(group, row)| (group_key(*group), row.key.clone()),
                            move |entry, _| {
                                let pane = pane.clone();
                                let row = move || entry.get().1.clone();
                                let is_directory = move || row().directory;
                                let expanded = move || row().expanded;
                                let is_selected = computed({
                                    let pane = pane.clone();
                                    move || {
                                        let row = entry.get().1;
                                        if row.directory {
                                            return false;
                                        }
                                        pane.state().files.worktree.as_ref().is_some_and(|file| {
                                            file.side == side_for(group, row.change)
                                                && String::from_utf8_lossy(file.path.as_bytes())
                                                    == row.key
                                        })
                                    }
                                });
                                let key = entry.get().1.key.clone();
                                view()
                                    .flex_row()
                                    .items_center()
                                    .min_w(px(0.0))
                                    .h(px(dimension::FILE_TREE_ROW_HEIGHT))
                                    .child(dynamic(move || style::git_tree_guides(row().depth)))
                                    .child(
                                        style::files_tree_row()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .style_when(
                                                move || is_selected.get(),
                                                |s| {
                                                    s.bg(style::color(ColorRole::SelectedRow))
                                                        .text_color(style::color(ColorRole::Text))
                                                        .font_weight(style::weight::SELECTED_ROW)
                                                        .shadow(style::selected_row_shadows())
                                                        .style_when(dark, |s| {
                                                            s.shadow(
                                                                style::selected_row_shadows_for(
                                                                    true,
                                                                ),
                                                            )
                                                        })
                                                },
                                            )
                                            .hover(move |s| {
                                                s.bg(move || {
                                                    if is_selected.get() {
                                                        style::color(ColorRole::SelectedRow).into()
                                                    } else {
                                                        style::hover_surface()
                                                    }
                                                })
                                            })
                                            .role(nsh_core::AccessibilityRole::Button)
                                            .accessibility_state(move || {
                                                nsh_core::AccessibilityState {
                                                    selected: is_selected.get(),
                                                    expanded: is_directory().then_some(expanded()),
                                                    ..nsh_core::AccessibilityState::default()
                                                }
                                            })
                                            .label(move || {
                                                let row = row();
                                                match (row.change, row.directory) {
                                                    (Some(change), false) => format!(
                                                        "{} · {}",
                                                        tr(copy, status::change_label(change)),
                                                        row.key
                                                    ),
                                                    _ => row.key.clone(),
                                                }
                                            })
                                            .on_press({
                                                let key = key.clone();
                                                move || {
                                                    let entry = entry.get_untracked();
                                                    let row = entry.1;
                                                    if row.directory {
                                                        folded.update(|set| {
                                                            if !set.remove(&key) {
                                                                set.insert(key.clone());
                                                            }
                                                        });
                                                        return;
                                                    }
                                                    let repository = model
                                                        .with(|m| m.observed_repository().cloned());
                                                    let Some(repository) = repository else {
                                                        return;
                                                    };
                                                    let Some(path) = model.with(|m| {
                                                        let status = m.displayed_status()?;
                                                        status::rows(&status.paths, group)
                                                            .into_iter()
                                                            .find(|entry| {
                                                                String::from_utf8_lossy(
                                                                    entry.path.as_bytes(),
                                                                ) == row.key
                                                            })
                                                            .map(|entry| entry.path)
                                                    }) else {
                                                        return;
                                                    };
                                                    let side = side_for(group, row.change);
                                                    let Some(status_version) = model.with(|m| {
                                                        m.displayed_status()
                                                            .map(|status| status.version())
                                                    }) else {
                                                        return;
                                                    };
                                                    pane.select_worktree_file(GitWorktreeFile {
                                                        workspace: pane.workspace().clone(),
                                                        repository,
                                                        path,
                                                        side,
                                                        status_version,
                                                    });
                                                    if narrow.get_untracked() {
                                                        pane.update(|pane| {
                                                            pane.inspector_open = false
                                                        });
                                                    }
                                                }
                                            })
                                            .child(
                                                style::tree_disclosure_slot().child(when(
                                                    is_directory,
                                                    move || {
                                                        style::tree_disclosure_chevron(expanded)
                                                    },
                                                )),
                                            )
                                            .child(when(is_directory, move || {
                                                nsh_core::element::svg(move || {
                                                    nsh_core::element::ImageSrc::svg_markup(
                                                        octarium_ui_kit::icons::markup(
                                                            if expanded() {
                                                                "folder-open"
                                                            } else {
                                                                "folder"
                                                            },
                                                        )
                                                        .unwrap_or_default(),
                                                    )
                                                })
                                                .size(px(dimension::FILE_TREE_ICON))
                                                .flex_none()
                                                .text_color(style::color(ColorRole::Link))
                                            }))
                                            .child(when(move || !is_directory(), changed_file_icon))
                                            .child(
                                                text(move || row().name)
                                                    .text_color(move || {
                                                        let row = row();
                                                        style::color(
                                                            row.change.map_or(
                                                                ColorRole::Text,
                                                                status::tone,
                                                            ),
                                                        )
                                                    })
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .truncate(),
                                            )
                                            .child(reactive_lines(move || row().lines)),
                                    )
                            },
                        )),
                )
        }))
        .into_element();

    let selected_label = computed({
        let pane = pane.clone();
        move || {
            pane.state()
                .files
                .worktree
                .as_ref()
                .map(|file| String::from_utf8_lossy(file.path.as_bytes()).into_owned())
        }
    });
    let wrap = signal(pane.state().diff_wrap);
    let split = signal(pane.state().diff_split);
    let ignore = signal(pane.state().ignore_whitespace);
    {
        let pane_persist = pane.clone();
        effect(move || {
            let next = wrap.get();
            pane_persist.update(|pane| {
                if pane.diff_wrap != next {
                    pane.diff_wrap = next;
                }
            });
        });
        let pane_sync = pane.clone();
        effect(move || {
            let next = pane_sync.state().diff_wrap;
            if wrap.get_untracked() != next {
                wrap.set(next);
            }
        });
    }
    {
        let pane_persist = pane.clone();
        effect(move || {
            let next = split.get();
            pane_persist.update(|pane| {
                if pane.diff_split != next {
                    pane.diff_split = next;
                }
            });
        });
        let pane_sync = pane.clone();
        effect(move || {
            let next = pane_sync.state().diff_split;
            if split.get_untracked() != next {
                split.set(next);
            }
        });
    }
    {
        let pane_persist = pane.clone();
        effect(move || {
            let next = ignore.get();
            pane_persist.update(|pane| {
                if pane.ignore_whitespace != next {
                    pane.ignore_whitespace = next;
                }
            });
        });
        let pane_sync = pane.clone();
        effect(move || {
            let next = pane_sync.state().ignore_whitespace;
            if ignore.get_untracked() != next {
                ignore.set(next);
            }
        });
    }
    let live_diff = computed(move || {
        let file = selected.get()?;
        let ignore_now = ignore.get();
        model.with(|m| {
            let status = m.displayed_status()?;
            if status.version() != file.status_version {
                return None;
            }
            let repo = m.observed_repository()?;
            m.worktree_diff
                .as_ref()
                .filter(|diff| {
                    diff.workspace == file.workspace
                        && &diff.repository == repo
                        && diff.path == file.path
                        && diff.side == super::diff_side(file.side)
                        && diff.status_version == file.status_version
                        && diff.ignore_whitespace == ignore_now
                })
                .map(|diff| diff.content.clone())
        })
    });
    let content = live_diff;
    let has_patch = computed(move || content.get().is_some());
    let error = computed(move || model.with(|m| m.error.clone()));
    let allowed = signal(None::<(Vec<u8>, GitChangeSide, u64)>);
    let key = computed(move || {
        selected.get().map(|file| {
            (
                file.path.as_bytes().to_vec(),
                file.side,
                file.status_version,
            )
        })
    });
    let expanded = computed(move || key.get().is_some() && allowed.get() == key.get());
    let parsed = computed(move || {
        let content = content.get()?;
        let text = match &content {
            octarium_api::git::GitDiffContent::Text(text) => text,
            octarium_api::git::GitDiffContent::Sides { patch, .. } => patch,
            _ => return None,
        };
        Some(crate::patch::parse_hunks(text, expanded.get()))
    });
    let native = computed(move || split.get() || wrap.get());
    let show_native = computed(move || {
        native.get()
            && !expanded.get()
            && parsed.with(|p| p.as_ref().is_some_and(|p| !p.limited && !p.rows.is_empty()))
    });
    let detail = computed(move || match selected.get().map(|file| file.side) {
        Some(GitChangeSide::Staged) => tr(copy, MessageId::GitDiffStagedRange),
        Some(GitChangeSide::Unstaged) => tr(copy, MessageId::GitDiffUnstagedRange),
        Some(GitChangeSide::Untracked) => tr(copy, MessageId::GitDiffUntrackedRange),
        None => String::new(),
    });
    let close_preview = {
        let pane = pane.clone();
        move || {
            pane.update(|pane| {
                pane.preview_open = false;
            });
        }
    };

    let preview_toolbar = view()
        .test_id("git-worktree-patch-toolbar")
        .flex_row()
        .flex_none()
        .items_center()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .px(px(space::SM))
        .py(px(space::XS))
        .border_b(px(dimension::BORDER))
        .border_color(style::line_border())
        .child(
            text(move || selected_label.get().unwrap_or_default())
                .modern_type(typography::TAB)
                .flex_1()
                .min_w(px(0.0))
                .truncate(),
        )
        .child(
            text(move || detail.get())
                .modern_secondary()
                .flex_none()
                .max_w(relative(0.4))
                .truncate(),
        )
        .child(style::toolbar_copy_action(
            dimension::GIT_TOOLBAR_ICON,
            move || tr(copy, MessageId::GitDiffCopyPath),
            move || {
                let Some(file) = selected.get_untracked() else {
                    return false;
                };
                drop(nsh_core::element::set_clipboard_text(
                    String::from_utf8_lossy(file.path.as_bytes()).into_owned(),
                ));
                true
            },
        ))
        .child(
            icon_action("code", copy, MessageId::GitDiffIgnoreWhitespace)
                .selected(move || ignore.get())
                .disabled(move || !has_patch.get() || loading.get())
                .on_press(move || ignore.update(|value| *value = !*value)),
        )
        .child(
            icon_action("list", copy, MessageId::GitDiffWrap)
                .selected(move || wrap.get())
                .on_press(move || wrap.update(|value| *value = !*value)),
        )
        .child(
            icon_action("columns-2", copy, MessageId::GitDiffSplit)
                .selected(move || split.get())
                .on_press(move || split.update(|value| *value = !*value)),
        )
        .child(icon_action("close", copy, MessageId::GitClosePreview).on_press(close_preview));

    let waiting = view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .items_center()
        .justify_center()
        .px(px(space::MD))
        .style_when(move || has_patch.get(), |s| s.hidden())
        .child(when(
            move || loading.get(),
            move || {
                octarium_ui_kit::surface::loading_state(move || tr(copy, MessageId::GitLoading))
            },
        ))
        .child(when(
            move || !loading.get() && !has_patch.get() && error.get().is_some(),
            move || {
                view()
                    .flex_col()
                    .items_center()
                    .gap(px(space::XS))
                    .child(text(move || error.get().unwrap_or_default()).modern_secondary())
                    .child(
                        octarium_ui_kit::button::button(
                            octarium_ui_kit::button::ButtonTone::Ghost,
                            octarium_ui_kit::button::ButtonSize::Compact,
                        )
                        .on_press(move || reload.update(|n| *n = n.wrapping_add(1)))
                        .child(text(move || tr(copy, MessageId::GitDiffRetry)).modern_secondary()),
                    )
            },
        ));

    let patch_body = view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .gap(px(space::XS))
        .style_when(move || !has_patch.get(), |s| s.hidden())
        .child(when(
            move || native.get() && expanded.get(),
            move || text(move || tr(copy, MessageId::GitDiffUnifiedFallback)).modern_secondary(),
        ))
        .child(when(
            move || show_native.get(),
            move || {
                use nsh_base::DiffLayout;
                nsh_base::diff_view()
                    .patch(move || {
                        content.get().and_then(|content| match content {
                            octarium_api::git::GitDiffContent::Text(text)
                            | octarium_api::git::GitDiffContent::Sides { patch: text, .. } => {
                                Some(text.into())
                            }
                            _ => None,
                        })
                    })
                    .layout(move || {
                        if split.get() {
                            DiffLayout::Split
                        } else {
                            DiffLayout::Unified
                        }
                    })
                    .language(move || {
                        selected.get().map(|file| {
                            String::from_utf8_lossy(file.path.as_bytes())
                                .into_owned()
                                .into()
                        })
                    })
                    .soft_wrap(move || wrap.get())
                    .h(px(dimension::DIFF_PREVIEW_HEIGHT))
                    .test_id("git-worktree-diff-native")
                    .w_full()
            },
        ))
        .child(when(
            move || parsed.with(|p| p.as_ref().is_some_and(|p| p.limited)),
            move || {
                view()
                    .flex_col()
                    .px(px(space::SM))
                    .child(
                        text(move || tr(copy, MessageId::GitTilePatchLimited)).modern_secondary(),
                    )
                    .child(when(
                        move || !expanded.get(),
                        move || {
                            read_button()
                                .on_press(move || allowed.set(key.get_untracked()))
                                .child(
                                    text(move || tr(copy, MessageId::GitTilePatchReveal))
                                        .modern_secondary(),
                                )
                        },
                    ))
            },
        ))
        .child(when(
            move || content.get().is_some() && parsed.with(Option::is_none) && !show_native.get(),
            move || {
                text(move || {
                    content.get().map_or_else(String::new, |content| {
                        super::super::presentation::diff_text(&content, copy)
                    })
                })
                .modern_secondary()
                .px(px(space::SM))
                .py(px(space::SM))
            },
        ))
        .child(
            list(
                move || {
                    parsed.with(|p| {
                        p.as_ref().map_or(
                            0,
                            |p: &crate::patch::Patch| {
                                if show_native.get() { 0 } else { p.rows.len() }
                            },
                        )
                    })
                },
                move |position| {
                    let bound = computed(move || {
                        parsed.with(|p| p.as_ref()?.rows.get(position.index()).cloned())
                    });
                    view().min_w(px(0.0)).child(dynamic(move || {
                        bound
                            .get()
                            .map(|row| super::super::patch_view::patch_row(&row))
                    }))
                },
            )
            .viewport(ListViewport::Parent)
            .estimated_item_size(px(dimension::DIFF_ROW_HEIGHT))
            .w_full()
            .style_when(move || show_native.get(), |s| s.hidden()),
        );

    let preview = view()
        .relative()
        .flex_col()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .border_t(px(dimension::BORDER))
        .border_color(style::line_border())
        .bg(style::wash_surface())
        .style_when(
            move || !preview_open.get() || selected.get().is_none(),
            |s| s.hidden(),
        )
        .style_when(move || narrow.get(), |s| s.flex_1())
        .style_when(move || !narrow.get(), |s| s.flex_none().h(px(280.0)))
        .child(preview_toolbar)
        .child(waiting)
        .child(
            style::quiet_scroll()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .style_when(move || !has_patch.get(), |s| s.hidden())
                .child(patch_body),
        );

    view()
        .test_id("git-worktree-view")
        .flex_col()
        .flex_1()
        .flex_col()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .style_when(move || narrow.get(), |s| s.flex_col())
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_none()
                .gap(px(space::XS))
                .px(px(space::SM))
                .py(px(space::XS))
                .border_b(px(dimension::BORDER))
                .border_color(style::line_border())
                .child(
                    text(move || tr(copy, MessageId::GitViewWorktree))
                        .modern_type(typography::TAB)
                        .font_weight(weight::EMPHASIS)
                        .flex_1()
                        .truncate(),
                )
                .child(when(
                    {
                        let pane = pane.clone();
                        move || pane.state().view == crate::pane::GitPaneView::Worktree
                    },
                    {
                        let refresh = refresh.clone();
                        move || {
                            let refresh = refresh.clone();
                            icon_action("refresh-cw", copy, MessageId::GitRefresh)
                                .disabled(move || blocked.get())
                                .disabled_style(|s| s.opacity(1.0))
                                .on_press(move || {
                                    refresh();
                                    reload.update(|n| *n = n.wrapping_add(1));
                                })
                        }
                    },
                )),
        )
        .child(
            view()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .min_w(px(0.0))
                .style_when(
                    move || !displayed_repo.get() && !loading.get(),
                    |s| s.hidden(),
                )
                .child(
                    style::quiet_scroll()
                        .flex_col()
                        .flex_1()
                        .min_h(px(0.0))
                        .child(groups),
                )
                .child(preview),
        )
        .child(when(
            move || !displayed_repo.get() && !loading.get(),
            move || {
                view()
                    .flex_1()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .px(px(space::MD))
                    .child(text(move || tr(copy, MessageId::GitNotRepository)).modern_secondary())
            },
        ))
        .into_element()
}

fn group_key(group: status::Group) -> &'static str {
    match group {
        status::Group::Conflicts => "conflicts",
        status::Group::Unstaged => "unstaged",
        status::Group::Staged => "staged",
    }
}

fn side_for(group: status::Group, change: Option<GitChange>) -> GitChangeSide {
    match group {
        status::Group::Staged => GitChangeSide::Staged,
        status::Group::Unstaged if change == Some(GitChange::Untracked) => GitChangeSide::Untracked,
        status::Group::Unstaged | status::Group::Conflicts => GitChangeSide::Unstaged,
    }
}

fn reactive_lines(
    lines: impl Fn() -> Option<octarium_api::git::GitLineStats> + Copy + 'static,
) -> impl IntoElement {
    let side = move |sign: &'static str,
                     role: ColorRole,
                     count: fn(octarium_api::git::GitLineStats) -> u64| {
        let value = move || lines().map_or(0, count);
        when(
            move || value() > 0,
            move || {
                text(move || format!("{sign}{}", value()))
                    .modern_secondary()
                    .tabular_nums()
                    .text_color(style::color(role))
                    .flex_none()
                    .whitespace_nowrap()
            },
        )
    };
    view()
        .flex_row()
        .items_center()
        .flex_none()
        .gap(px(dimension::GIT_STAT_GAP))
        .style_when(
            move || lines().is_none_or(|n| n.added == 0 && n.removed == 0),
            |s| s.hidden(),
        )
        .child(side("+", ColorRole::GitAdded, |n| n.added))
        .child(side("−", ColorRole::GitDeleted, |n| n.removed))
}
