//! Workspace view: real staged/unstaged/untracked/conflict status grouped in
//! the same tree the Files pane teaches. Selecting a file opens its read-only
//! working-tree comparison in the preview area.

use std::{collections::BTreeSet, rc::Rc};

use nsh_core::prelude::*;
use octarium_api::git::{GitChange, GitDiffContent, GitWorktreeDiff};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    design::dimension,
    style::{self, ColorRole, ModernStyled, space, typography, weight},
};
use std::sync::Arc;

use super::super::{changed_file_icon_for, changes, folder_icon_for, read_button, status, tr};
use super::{TileContext, icon_action};
use crate::{
    pane::{GitChangeSide, GitWorktreeFile},
    reader::GitAction,
};

#[derive(Clone, Copy)]
pub(super) struct Preview {
    files: Memo<Vec<GitWorktreeFile>>,
    patches: Signal<Vec<Arc<GitWorktreeDiff>>>,
    height: Signal<f32>,
}

fn matches_file(diff: &GitWorktreeDiff, file: &GitWorktreeFile, ignore: bool) -> bool {
    diff.workspace == file.workspace
        && diff.repository == file.repository
        && diff.path == file.path
        && diff.side == super::diff_side(file.side)
        && diff.status_version == file.status_version
        && diff.ignore_whitespace == ignore
}

fn patch_text(diff: &GitWorktreeDiff) -> Option<&str> {
    match &diff.content {
        GitDiffContent::Text(patch) | GitDiffContent::Sides { patch, .. } => Some(patch),
        _ => None,
    }
}

impl Preview {
    pub(super) fn new(model: Prop<crate::reader::GitView>) -> Self {
        let files = computed(move || {
            model.with(|m| {
                let (Some(status), Some(repository), Some(scope)) = (
                    m.displayed_status(),
                    m.observed_repository(),
                    m.scope.as_ref(),
                ) else {
                    return Vec::new();
                };
                let status_version = status.version();
                let mut files = Vec::new();
                for group in status::Group::ALL {
                    for row in status::rows(&status.paths, group) {
                        files.push(GitWorktreeFile {
                            workspace: scope.workspace.clone(),
                            repository: repository.clone(),
                            path: row.path,
                            side: side_for(group, Some(row.change)),
                            status_version,
                        });
                    }
                }
                files
            })
        });
        Self {
            files,
            patches: signal(Vec::new()),
            height: signal(0.),
        }
    }

    pub(super) fn clear(self) {
        self.patches.set(Vec::new());
    }

    // The reader serves one side of one path at a time. Fill the initial
    // unified viewport in order, keeping large patches in the virtual reader.
    pub(super) fn demand(
        self,
        selected: GitWorktreeFile,
        live: Option<&Arc<GitWorktreeDiff>>,
        ignore: bool,
        unified: bool,
    ) -> Option<GitWorktreeFile> {
        let mut patches = self.patches.get_untracked();
        if !patches
            .first()
            .is_some_and(|d| matches_file(d, &selected, ignore))
        {
            patches.clear();
            if let Some(diff) = live.filter(|d| matches_file(d, &selected, ignore)) {
                patches.push(diff.clone());
            }
            self.patches.set(patches.clone());
        }
        if patches.is_empty() {
            return Some(selected);
        }
        if !unified || !self.files.with(|files| files.first() == Some(&selected)) {
            return None;
        }
        let height = self.height.get();
        let mut used = 44.;
        for diff in &patches {
            let patch = patch_text(diff)?;
            if patch.len() > 64 * 1024 {
                return None;
            }
            used += 52. + patch.lines().count() as f32 * dimension::DIFF_ROW_HEIGHT;
        }
        if patches.len() >= 8 || used >= height {
            return None;
        }
        let next = self.files.with(|files| files.get(patches.len()).cloned())?;
        if let Some(diff) = live.filter(|d| matches_file(d, &next, ignore)) {
            let text = patch_text(diff)?;
            if text.len() > 64 * 1024 || text.lines().count() > 80 {
                return None;
            }
            self.patches.update(|patches| patches.push(diff.clone()));
            return self.demand(selected, None, ignore, unified);
        }
        Some(next)
    }
}

pub(super) fn panel(ctx: TileContext, narrow: Memo<bool>) -> (AnyElement, AnyElement) {
    use super::super::{count, head};
    use super::layout::{self, Edge};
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
        move || !pane.state().worktree_closed
    });
    let stack = ctx.worktree;
    let files = stack.files;
    let index = computed(move || {
        selected
            .with(|s| files.with(|files| files.iter().position(|file| s.as_ref() == Some(file))))
    });
    let nav_pane = pane.clone();
    let navigate = move |forward: bool| {
        let pane = nav_pane.clone();
        let next = computed(move || {
            let index = index.get()?;
            let i = if forward {
                index + 1
            } else {
                index.checked_sub(1)?
            };
            files.with(|files| files.get(i).cloned())
        });
        icon_action(
            if forward { "arrow-down" } else { "arrow-up" },
            copy,
            if forward {
                MessageId::GitNextFile
            } else {
                MessageId::GitPreviousFile
            },
        )
        .disabled(move || next.get().is_none())
        .on_press(move || {
            if let Some(file) = next.get_untracked() {
                pane.select_worktree_file(file);
            }
        })
    };
    let active = computed({
        let pane = pane.clone();
        move || pane.view() == crate::pane::GitPaneView::Worktree
    });
    {
        let pane = pane.clone();
        effect(move || {
            if active.get()
                && !narrow.get()
                && selected.get().is_none()
                && let Some(file) = files.with(|files| files.first().cloned())
            {
                pane.select_worktree_file(file);
            }
        });
    }
    let total = computed(move || status_now.with(|s| s.as_ref().map_or(0, |s| s.paths.len())));
    let totals = computed(move || {
        let status = status_now.get()?;
        status
            .paths
            .iter()
            .flat_map(|p| [p.index_lines, p.worktree_lines])
            .flatten()
            .reduce(|a, b| octarium_api::git::GitLineStats {
                added: a.added.saturating_add(b.added),
                removed: a.removed.saturating_add(b.removed),
            })
    });
    let flat = signal(false);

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
            // A shared path needs two explicit comparisons only if it has
            // changes in both the index and the working tree.
            let grouped = computed(move || files.with(Vec::len) > total.get());
            let rows = computed(move || {
                let Some(status) = status_now.get() else {
                    return Vec::new();
                };
                if !grouped.get() && group != status::Group::Unstaged {
                    return Vec::new();
                }
                let entries = status::Group::ALL
                    .into_iter()
                    .filter(|g| !grouped.get() || *g == group)
                    .flat_map(|g| {
                        status::rows(&status.paths, g)
                            .into_iter()
                            .map(move |row| (g, row))
                    })
                    .collect::<Vec<_>>();
                let mut tree = changes::rows_of(
                    entries
                        .iter()
                        .map(|(_, row)| row)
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
                if flat.get() {
                    tree.retain(|row| !row.directory);
                    for row in &mut tree {
                        row.name = row.key.clone();
                        row.depth = 0;
                    }
                }
                tree.into_iter()
                    .map(|row| (row.file.map_or(group, |i| entries[i].0), row))
                    .collect::<Vec<_>>()
            });
            let group_key_name = group_key(group);
            let group_collapsed = computed(move || {
                grouped.get() && collapsed_groups.with(|set| set.contains(&group_key_name))
            });
            let count = computed(move || {
                status_now.with(|s| {
                    s.as_ref()
                        .map_or(0, |s| status::rows(&s.paths, group).len())
                })
            });
            view()
                .flex_col()
                .min_w(px(0.0))
                .style_when(move || rows.with(Vec::is_empty), |s| s.hidden())
                .child(when(
                    move || grouped.get(),
                    move || {
                        octarium_ui_kit::row::collapsible_header(
                            move || !group_collapsed.get(),
                            move || {
                                copy.with(|i18n| {
                                    i18n.borrow_mut().tr(
                                        group.title(),
                                        &[(
                                            "count",
                                            octarium_i18n::message::UiValue::Unsigned(
                                                count.get() as u64
                                            ),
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
                        )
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
                                let group = entry.get_untracked().0;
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
                                                    s.bg(style::color(ColorRole::Selection))
                                                        .text_color(style::color(ColorRole::Text))
                                                        .font_weight(style::weight::SELECTED_ROW)
                                                },
                                            )
                                            .hover(move |s| {
                                                s.bg(move || {
                                                    if is_selected.get() {
                                                        style::color(ColorRole::Selection).into()
                                                    } else {
                                                        style::wash_surface()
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
                                                folder_icon_for(move || row().name, expanded)
                                            }))
                                            .child(when(
                                                move || !is_directory(),
                                                move || changed_file_icon_for(move || row().name),
                                            ))
                                            .child(
                                                text(move || row().name)
                                                    .text_color(style::color(ColorRole::Text))
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .truncate(),
                                            )
                                            .child(reactive_lines(move || row().lines))
                                            .child(when(
                                                move || !is_directory() && row().change.is_some(),
                                                move || {
                                                    let change_now = move || {
                                                        row().change.unwrap_or(GitChange::Modified)
                                                    };
                                                    text(move || status::code(change_now()))
                                                        .font_family("monospace")
                                                        .modern_type(typography::SECONDARY)
                                                        .font_weight(weight::EMPHASIS)
                                                        .w(px(16.0))
                                                        .flex_none()
                                                        .text_right()
                                                        .text_color(move || {
                                                            style::color(status::tone(change_now()))
                                                        })
                                                },
                                            )),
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
        let ignore = ignore.get();
        if !active.get() || !preview_open.get() || !files.with(|files| files.contains(&file)) {
            return None;
        }
        stack.patches.with(|patches| {
            patches
                .first()
                .filter(|d| matches_file(d, &file, ignore))
                .cloned()
        })
    });
    let content = computed(move || live_diff.get().map(|diff| diff.content.clone()));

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
    let preview_toolbar = when(move || active.get(), {
        let pane = pane.clone();
        move || {
            let pane = pane.clone();
            view()
                .test_id("git-worktree-patch-toolbar")
                .flex_row()
                .flex_none()
                .items_center()
                .min_w(px(0.0))
                .gap(px(space::XS))
                .px(px(space::SM))
                .h(px(44.))
                .border_b(px(dimension::BORDER))
                .border_color(style::line_border())
                .child(when(
                    move || selected_label.get().is_some(),
                    move || changed_file_icon_for(move || selected_label.get().unwrap_or_default()),
                ))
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
                .child(navigate(false))
                .child(navigate(true))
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
                    icon_action("space", copy, MessageId::GitDiffIgnoreWhitespace)
                        .selected(move || ignore.get())
                        .disabled(move || !has_patch.get() || loading.get())
                        .on_press(move || ignore.update(|value| *value = !*value)),
                )
                .child(
                    icon_action("wrap-text", copy, MessageId::GitDiffWrap)
                        .selected(move || wrap.get())
                        .on_press(move || wrap.update(|value| *value = !*value)),
                )
                .child(
                    icon_action("columns-2", copy, MessageId::GitDiffSplit)
                        .selected(move || split.get())
                        .on_press(move || split.update(|value| *value = !*value)),
                )
                .child(
                    icon_action("close", copy, MessageId::GitClosePreview)
                        .on_press(move || pane.update(|p| p.worktree_closed = true)),
                )
        }
    });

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
        .flex_none()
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
                    .h_full()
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

    let following = dynamic(move || {
        if narrow.get() || native.get() || live_diff.get().is_none() {
            return None;
        }
        let patches = stack.patches.get();
        Some(
            view()
                .flex_col()
                .flex_none()
                .children(patches.iter().skip(1).map(|diff| {
                    let patch =
                        crate::patch::parse_hunks(patch_text(diff).unwrap_or_default(), false);
                    view()
                        .flex_col()
                        .flex_none()
                        .child(file_heading(diff.clone(), copy, false))
                        .children(
                            patch
                                .rows
                                .iter()
                                .map(|row| super::super::patch_view::patch_row(row)),
                        )
                })),
        )
    });
    let preview = view()
        .on_layout(move |frame: &Bounds<Points>| {
            if stack.height.get_untracked() != frame.size.height.0 {
                stack.height.set(frame.size.height.0);
            }
        })
        .relative()
        .flex_col()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(style::color(ColorRole::Pane))
        .style_when(
            move || !preview_open.get() || selected.get().is_none(),
            |s| s.hidden(),
        )
        .flex_1()
        .child(preview_toolbar)
        .child(waiting)
        .child(
            style::quiet_scroll()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .style_when(move || !has_patch.get(), |s| s.hidden())
                .child(dynamic(move || {
                    live_diff.get().map(|diff| file_heading(diff, copy, true))
                }))
                .child(patch_body)
                .child(following),
        );

    let content = view()
        .test_id("git-worktree-view")
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .min_w(px(0.))
        .bg(style::color(ColorRole::Pane))
        .child(preview)
        .child(when(
            move || !preview_open.get() || selected.get().is_none(),
            move || {
                view().flex_1().items_center().justify_center().child(
                    text(move || {
                        tr(
                            copy,
                            if !displayed_repo.get() {
                                MessageId::GitNotRepository
                            } else if clean.get() {
                                MessageId::GitClean
                            } else {
                                MessageId::GitSelectFileHint
                            },
                        )
                    })
                    .modern_secondary(),
                )
            },
        ));
    let size = layout::measure();
    let details = computed(move || active.get() && displayed_repo.get() && !narrow.get());
    let (height, grip) = layout::divider(&ctx, size, Edge::Details, details, None);
    let inspector = view()
        .test_id("git-worktree-files")
        .relative()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .overflow_hidden()
        .on_layout(layout::record(size))
        .bg(style::color(ColorRole::Pane))
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_none()
                .gap(px(space::XS))
                .px(px(space::MD))
                .h(px(44.))
                .border_b(px(dimension::BORDER))
                .border_color(style::line_border())
                .child(
                    text(move || {
                        format!("{} {}", tr(copy, MessageId::GitChangedFiles), total.get())
                    })
                    .modern_type(typography::TAB)
                    .font_weight(weight::EMPHASIS)
                    .flex_1()
                    .truncate(),
                )
                .child(reactive_lines(move || totals.get()))
                .child(
                    icon_action("list", copy, MessageId::GitFlatFiles).on_press(move || {
                        folded.set(BTreeSet::new());
                        flat.update(|v| *v = !*v);
                    }),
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
                .child(when(
                    move || details.get(),
                    move || {
                        style::quiet_scroll()
                            .test_id("git-worktree-status")
                            .flex_none()
                            .h(move || px(height.get()))
                            .border_t(px(dimension::BORDER))
                            .border_color(style::line_border())
                            .child(
                                view()
                                    .flex_col()
                                    .p(px(space::MD))
                                    .gap(px(space::MD))
                                    .child(
                                        text(move || tr(copy, MessageId::GitWorktreeStatus))
                                            .modern_type(typography::TAB)
                                            .font_weight(weight::EMPHASIS),
                                    )
                                    .child(
                                        text(move || tr(copy, MessageId::GitLocalChanges))
                                            .font_weight(weight::EMPHASIS),
                                    )
                                    .child(
                                        text(move || {
                                            count(copy, MessageId::GitWorktreeSummary, total.get())
                                        })
                                        .modern_secondary(),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .child(
                                                text(move || tr(copy, MessageId::GitBranchLabel))
                                                    .modern_secondary()
                                                    .w(px(60.)),
                                            )
                                            .child(super::super::labels::branch_chip(
                                                move || {
                                                    model.with(|m| {
                                                        head::head_of(m)
                                                            .and_then(|h| h.branch.clone())
                                                            .unwrap_or_default()
                                                    })
                                                },
                                                || style::git_lane(0),
                                            )),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .child(text("HEAD").modern_secondary().w(px(60.)))
                                            .child(
                                                text(move || {
                                                    model.with(|m| {
                                                        head::head_of(m)
                                                            .and_then(|h| h.oid.as_deref())
                                                            .map_or_else(
                                                                String::new,
                                                                head::short_oid,
                                                            )
                                                    })
                                                })
                                                .modern_secondary()
                                                .text_color(style::color(ColorRole::Link)),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .child(
                                                text(move || tr(copy, MessageId::GitStagedLabel))
                                                    .modern_secondary()
                                                    .w(px(60.)),
                                            )
                                            .child(
                                                text(move || {
                                                    count(
                                                        copy,
                                                        MessageId::GitFileCount,
                                                        files.with(|files| {
                                                            files
                                                                .iter()
                                                                .filter(|f| {
                                                                    f.side == GitChangeSide::Staged
                                                                })
                                                                .count()
                                                        }),
                                                    )
                                                })
                                                .modern_secondary(),
                                            ),
                                    ),
                            )
                    },
                )),
        )
        .child(grip);
    (content.into_element(), inspector.into_element())
}

fn file_heading(diff: Arc<GitWorktreeDiff>, copy: super::GitCopy, selected: bool) -> View {
    let path = String::from_utf8_lossy(diff.path.as_bytes()).into_owned();
    let icon_path = path.clone();
    let range = match diff.side {
        octarium_api::git::GitDiffSide::Staged => MessageId::GitDiffStagedRange,
        octarium_api::git::GitDiffSide::Unstaged => MessageId::GitDiffUnstagedRange,
        octarium_api::git::GitDiffSide::Untracked => MessageId::GitDiffUntrackedRange,
    };
    let mut lines = octarium_api::git::GitLineStats {
        added: 0,
        removed: 0,
    };
    if let Some(text) = patch_text(&diff) {
        for line in text.lines().skip_while(|line| !line.starts_with("@@")) {
            if line.starts_with('+') {
                lines.added += 1;
            }
            if line.starts_with('-') {
                lines.removed += 1;
            }
        }
    }
    view()
        .flex_row()
        .flex_none()
        .items_center()
        .h(px(40.))
        .gap(px(space::SM))
        .px(px(space::MD))
        .style_when(
            move || selected,
            |s| s.bg(style::color(ColorRole::Selection)),
        )
        .child(changed_file_icon_for(move || icon_path.clone()))
        .child(text(path).modern_type(typography::TAB).flex_1().truncate())
        .child(text(move || tr(copy, range)).modern_secondary().truncate())
        .child(reactive_lines(move || Some(lines)))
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
