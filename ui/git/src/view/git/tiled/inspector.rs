//! Commit inspector: changed-file tree on top and commit metadata at the bottom.
//! Clicking a file selects it as the diff preview's target; the preview itself
//! lives below the commit log on wide panes or as its own narrow stage.

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::git::{GitCommitTarget, GitLineStats};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    badge,
    design::dimension,
    style::{self, ColorRole, ModernStyled, space, typography, weight},
};

use super::super::{
    HistoryIdentity, changed_file_icon_for, changes, commit_line_totals, folder_icon_for,
    git_search_field, head, labels, read_button, status, tr,
};
use super::TileContext;
use crate::{pane::GitHistoryFile, reader::GitAction};

const META_LABEL_WIDTH: f32 = 52.0;
const STATUS_CODE_WIDTH: f32 = 16.0;

pub(super) fn panel(ctx: TileContext, narrow: Memo<bool>) -> AnyElement {
    let pane = ctx.pane.clone();
    let model = ctx.model;
    let copy = ctx.copy;
    let read = ctx.read.clone();
    let reload = ctx.reload;
    let selected = computed({
        let pane = pane.clone();
        move || pane.state().selected
    });
    let changes = computed(move || {
        let target = selected.get()?;
        model.with(|m| {
            (m.target.as_ref() == Some(&target))
                .then(|| m.changes.clone())
                .flatten()
        })
    });
    let loading = computed(move || model.with(|m| m.loading));
    let authority = computed(move || {
        let Some(target) = selected.get() else {
            return false;
        };
        model.with(|m| m.knows_commit(&target) || m.target_authority_matches(&target))
    });
    let error = computed(move || model.with(|m| m.error.clone()));
    let has_changes = computed(move || changes.get().is_some());

    let back = {
        let pane = pane.clone();
        Rc::new(move || {
            pane.update(|pane| {
                if pane.preview_open {
                    pane.preview_open = false;
                } else {
                    pane.inspector_open = false;
                }
            });
        }) as Rc<dyn Fn()>
    };
    let collapse = {
        let pane = pane.clone();
        Rc::new(move || pane.update(|pane| pane.inspector_collapsed = true)) as Rc<dyn Fn()>
    };

    // Candidate commit order for previous/next navigation and parent jumps.
    let candidates = computed(move || {
        model.with(|m| {
            let Some(target) = selected.get() else {
                return Vec::new();
            };
            let commits = m
                .graph
                .as_ref()
                .filter(|source| {
                    source.repository == target.repository
                        && source.service == target.service
                        && source.workspace == target.workspace
                        && source.value.commits.contains(&target.commit)
                })
                .map(|source| source.value.commits.as_slice())
                .or_else(|| {
                    m.snapshot
                        .as_ref()
                        .filter(|source| {
                            source.repository == target.repository
                                && source.service == target.service
                                && source.workspace == target.workspace
                        })
                        .map(|source| source.value.log.as_slice())
                });
            commits.map_or_else(Vec::new, |commits| {
                commits
                    .iter()
                    .map(|commit| GitCommitTarget {
                        commit: commit.clone(),
                        range_base: None,
                        ..target.clone()
                    })
                    .filter(|candidate| m.knows_commit(candidate))
                    .collect()
            })
        })
    });
    let adjacent = move |older: bool| {
        candidates.with(|targets| {
            let selected = selected.get()?;
            let index = targets
                .iter()
                .position(|target| target.commit.oid == selected.commit.oid)?;
            let index = if older {
                index.checked_add(1)?
            } else {
                index.checked_sub(1)?
            };
            targets.get(index).cloned()
        })
    };

    let navigate = {
        let pane_nav = pane.clone();
        move |icon: &'static str, label: MessageId, older: bool| {
            let pane = pane_nav.clone();
            super::icon_action(icon, copy, label)
                .disabled(move || adjacent(older).is_none() || !authority.get())
                .on_press(move || {
                    if let Some(target) = adjacent(older) {
                        pane.select_commit(target);
                    }
                })
        }
    };

    // The file tree keeps folded paths in pane state; the filter and flat
    // toggle are local presentation choices of this mounted inspector.
    let file_search_open = signal(false);
    let file_query = signal(String::new());
    let flat = signal(false);
    let file_rows = computed({
        let pane = pane.clone();
        move || {
            let Some(target) = selected.get() else {
                return Vec::new();
            };
            model.with(|m| {
                let Some(scope) = m.scope.clone() else {
                    return Vec::new();
                };
                if m.target.as_ref() != Some(&target) {
                    return Vec::new();
                }
                let Some(page) = m.changes.as_ref() else {
                    return Vec::new();
                };
                let needle = file_query.get().to_lowercase();
                let folded = pane.state().folded_paths;
                changes::rows_with_mode(
                    &page.files,
                    &page.lines,
                    &folded,
                    flat.get() || !needle.is_empty(),
                )
                .into_iter()
                .filter(|row| needle.is_empty() || row.key.to_lowercase().contains(&needle))
                .map(|row| (HistoryIdentity(scope.clone(), target.clone()), row))
                .collect::<Vec<_>>()
            })
        }
    });
    let files_count = computed(move || {
        changes
            .get()
            .map(|changes| changes.files.len())
            .unwrap_or(0)
    });
    let totals = computed(move || {
        let current = changes.get();
        current
            .as_ref()
            .and_then(|changes| commit_line_totals(changes))
    });

    let file_list = list(move || file_rows.with(Vec::len), {
        let pane = pane.clone();
        move |position| {
            let pane = pane.clone();
            let bound =
                computed(move || file_rows.with(|rows| rows.get(position.index()).cloned()));
            view().w_full().min_w(px(0.0)).child(each(
                move || bound.get().into_iter().collect::<Vec<_>>(),
                |(identity, row)| (identity.clone(), row.key.clone()),
                move |entry, _| {
                    let pane = pane.clone();
                    let pane_select = pane.clone();
                    let row = entry;
                    let row_now = move || row.get().1.clone();
                    let is_directory = move || row.get().1.directory;
                    let expanded = move || row.get().1.expanded;
                    let is_selected = computed(move || {
                        let current = row.get().1;
                        if current.directory {
                            return false;
                        }
                        let Some(index) = current.file else {
                            return false;
                        };
                        let Some(target) = selected.get() else {
                            return false;
                        };
                        model.with(|m| {
                            let Some(changes) = m.changes.as_ref() else {
                                return false;
                            };
                            let Some(file) = changes.files.get(index) else {
                                return false;
                            };
                            m.target.as_ref() == Some(&target)
                                && changes.commit == target.commit
                                && pane_select.state().files.history.as_ref().is_some_and(
                                    |history| history.target == target && &history.file == file,
                                )
                        })
                    });
                    let key = row_now().key;
                    view()
                        .flex_row()
                        .items_center()
                        .min_w(px(0.0))
                        .h(px(dimension::FILE_TREE_ROW_HEIGHT))
                        .child(dynamic(move || style::git_tree_guides(row_now().depth)))
                        .child(
                            style::files_tree_row()
                                .flex_1()
                                .min_w(px(0.0))
                                .style_when(
                                    move || is_selected.get(),
                                    |s| {
                                        s.bg(style::color(ColorRole::Selection))
                                            .text_color(style::color(ColorRole::Text))
                                            .font_weight(weight::SELECTED_ROW)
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
                                .accessibility_state(move || nsh_core::AccessibilityState {
                                    selected: is_selected.get(),
                                    expanded: is_directory().then_some(expanded()),
                                    ..nsh_core::AccessibilityState::default()
                                })
                                .label(move || {
                                    let row = row_now();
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
                                        let entry = row.get_untracked().1;
                                        if entry.directory {
                                            pane.update(|pane| {
                                                if !pane.folded_paths.remove(&key) {
                                                    pane.folded_paths.insert(key.clone());
                                                }
                                            });
                                            return;
                                        }
                                        let Some(index) = entry.file else {
                                            return;
                                        };
                                        let pick = model.with(|m| {
                                            let target = selected.get_untracked()?;
                                            if m.target.as_ref() != Some(&target) {
                                                return None;
                                            }
                                            let changes = m.changes.as_ref()?;
                                            if changes.commit != target.commit
                                                || changes.base != target.comparison_base()
                                            {
                                                return None;
                                            }
                                            changes
                                                .files
                                                .get(index)
                                                .cloned()
                                                .map(|file| GitHistoryFile { target, file })
                                        });
                                        if let Some(history) = pick {
                                            pane.open_history_file(history.target, history.file);
                                        }
                                    }
                                })
                                .child(
                                    style::tree_disclosure_slot()
                                        .child(when(is_directory, move || {
                                            style::tree_disclosure_chevron(expanded)
                                        })),
                                )
                                .child(when(is_directory, move || {
                                    folder_icon_for(move || row_now().name, expanded)
                                }))
                                .child(when(
                                    move || !is_directory(),
                                    move || changed_file_icon_for(move || row_now().name),
                                ))
                                .child(
                                    text(move || row_now().name)
                                        .text_color(style::color(ColorRole::Text))
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .truncate(),
                                )
                                .child(reactive_lines(move || row_now().lines))
                                .child(when(
                                    move || !is_directory() && row_now().change.is_some(),
                                    move || {
                                        let change_now = move || {
                                            row_now()
                                                .change
                                                .unwrap_or(octarium_api::git::GitChange::Modified)
                                        };
                                        text(move || status::code(change_now()))
                                            .font_family("monospace")
                                            .modern_type(typography::SECONDARY)
                                            .font_weight(weight::EMPHASIS)
                                            .w(px(STATUS_CODE_WIDTH))
                                            .flex_none()
                                            .text_right()
                                            .text_color(move || {
                                                style::color(status::tone(change_now()))
                                            })
                                    },
                                )),
                        )
                },
            ))
        }
    })
    .viewport(ListViewport::Parent)
    .estimated_item_size(px(dimension::FILE_TREE_ROW_HEIGHT))
    .w_full()
    .min_w(px(0.0))
    .keys(move || {
        file_rows.with(|rows| {
            rows.iter()
                .map(|(identity, row)| (identity.clone(), row.key.clone()))
                .collect::<Vec<_>>()
        })
    });

    // TOP: Changed Files (flexible height, scrollable tree)
    let files_header = view()
        .flex_row()
        .flex_none()
        .items_center()
        .h(px(44.0))
        .px(px(space::SM))
        .gap(px(space::XS))
        .border_b(px(dimension::BORDER))
        .border_color(style::line_border())
        .child(when(move || narrow.get(), {
            let back = back.clone();
            move || {
                let back = back.clone();
                super::icon_action("arrow-left", copy, MessageId::GitBackToLog)
                    .on_press(move || back())
            }
        }))
        .child(
            text(move || tr(copy, MessageId::GitChangedFiles))
                .modern_type(typography::TAB)
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Text))
                .truncate(),
        )
        .child(
            text(move || files_count.get().to_string())
                .modern_secondary()
                .tabular_nums()
                .flex_none(),
        )
        .child(view().flex_1())
        .child(when(
            move || totals.get().is_some(),
            move || line_totals_inline(totals.get().unwrap_or_default()),
        ))
        .child(
            super::icon_action("search", copy, MessageId::GitFilterFiles)
                .selected(move || file_search_open.get())
                .on_press(move || {
                    let next = !file_search_open.get_untracked();
                    file_search_open.set(next);
                    if !next {
                        file_query.set(String::new());
                    }
                }),
        )
        .child(
            super::icon_action("list", copy, MessageId::GitFlatFiles)
                .selected(move || flat.get())
                .on_press(move || flat.update(|value| *value = !*value)),
        )
        .child(when(move || !narrow.get(), {
            let collapse = collapse.clone();
            move || {
                let collapse = collapse.clone();
                super::icon_action("panel-right-close", copy, MessageId::GitToggleInspector)
                    .on_press(move || collapse())
            }
        }));

    let files_section = view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .overflow_hidden()
        .style_when(move || !has_changes.get(), |s| s.hidden())
        .child(files_header)
        .child(when(
            move || file_search_open.get(),
            move || {
                view()
                    .flex_none()
                    .px(px(space::SM))
                    .pt(px(space::XS))
                    .child(
                        git_search_field(
                            nsh_base::input()
                                .focus(|s| s.border_color(style::color(ColorRole::Focus)))
                                .label(move || tr(copy, MessageId::GitFilterFiles))
                                .placeholder(move || tr(copy, MessageId::GitFilterFiles))
                                .value(move || file_query.get())
                                .on_change(move |query: &str| {
                                    file_query
                                        .set(query[..query.floor_char_boundary(128)].to_owned());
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
                .child(when(
                    move || files_count.get() == 0,
                    move || {
                        view().p(px(space::SM)).child(
                            text(move || tr(copy, MessageId::GitNoChangedFiles)).modern_secondary(),
                        )
                    },
                ))
                .child(
                    view()
                        .flex_col()
                        .min_w(px(0.0))
                        .style_when(move || files_count.get() == 0, |s| s.hidden())
                        .child(file_list),
                ),
        );

    // BOTTOM: Commit Details (compact header + subject + body + 28px avatar + parents + refs)
    let commit_header = view()
        .flex_row()
        .flex_none()
        .items_center()
        .h(px(38.0))
        .px(px(space::SM))
        .gap(px(space::XXS))
        .child(
            text(move || tr(copy, MessageId::GitTileCommit))
                .modern_type(typography::TAB)
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Text))
                .flex_1()
                .truncate(),
        )
        .child(
            text(move || {
                selected
                    .get()
                    .map(|target| head::short_oid(&target.commit.oid))
                    .unwrap_or_default()
            })
            .font_family("monospace")
            .modern_type(typography::SECONDARY)
            .tabular_nums()
            .text_color(style::color(ColorRole::Link))
            .flex_none(),
        )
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
        .child(navigate("arrow-up", MessageId::GitNewerCommit, false))
        .child(navigate("arrow-down", MessageId::GitOlderCommit, true));

    let author_row = view()
        .flex_row()
        .items_center()
        .gap(px(space::SM))
        .min_w(px(0.0))
        .child(badge::initials_avatar(
            move || {
                changes
                    .get()
                    .map(|c| c.commit.author.clone())
                    .unwrap_or_default()
            },
            28.0,
        ))
        .child(
            view()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(1.0))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::XS))
                        .min_w(px(0.0))
                        .child(
                            text(move || {
                                changes
                                    .get()
                                    .map(|c| c.commit.author.clone())
                                    .unwrap_or_default()
                            })
                            .modern_type(typography::TAB)
                            .font_weight(weight::STRONG)
                            .text_color(style::color(ColorRole::Text))
                            .flex_none(),
                        )
                        .child(
                            text(move || {
                                changes
                                    .get()
                                    .map(|c| c.author_email.clone())
                                    .unwrap_or_default()
                            })
                            .modern_secondary()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate(),
                        ),
                )
                .child(
                    text(move || {
                        changes
                            .get()
                            .map(|c| head::commit_time(copy, c.commit.committed_at))
                            .unwrap_or_default()
                    })
                    .modern_secondary()
                    .tabular_nums()
                    .truncate(),
                ),
        );

    let parents_row = when(
        move || {
            selected
                .get()
                .is_some_and(|target| !target.commit.parents.is_empty())
        },
        {
            let pane_parents = pane.clone();
            move || {
                let pane = pane_parents.clone();
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(space::XS))
                    .min_w(px(0.0))
                    .child(
                        text(move || tr(copy, MessageId::GitParents))
                            .modern_secondary()
                            .w(px(META_LABEL_WIDTH))
                            .flex_none(),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .flex_wrap()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(space::XS))
                            .child(each(
                                move || {
                                    selected
                                        .get()
                                        .map(|target| target.commit.parents)
                                        .unwrap_or_default()
                                },
                                String::clone,
                                {
                                    let pane = pane.clone();
                                    move |oid, _| {
                                        let pane = pane.clone();
                                        let oid_now = oid;
                                        let target = computed(move || {
                                            let oid = oid_now.get();
                                            let parent = model.with(|m| {
                                                let changes = m.changes.as_ref()?;
                                                changes
                                                    .parent_commits
                                                    .iter()
                                                    .find(|parent| parent.oid == oid)
                                                    .cloned()
                                            });
                                            let selected = selected.get()?;
                                            parent.map(|commit| GitCommitTarget {
                                                commit,
                                                range_base: None,
                                                ..selected
                                            })
                                        });
                                        read_button()
                                            .disabled(move || target.get().is_none())
                                            .on_press(move || {
                                                if let Some(target) = target.get_untracked() {
                                                    pane.select_commit(target);
                                                }
                                            })
                                            .child(
                                                text(move || head::short_oid(&oid_now.get()))
                                                    .font_family("monospace")
                                                    .modern_type(typography::SECONDARY)
                                                    .tabular_nums()
                                                    .text_color(style::color(ColorRole::Link)),
                                            )
                                    }
                                },
                            )),
                    )
            }
        },
    );

    let refs_row = when(
        move || changes.get().is_some_and(|c| !c.refs.is_empty()),
        move || {
            view()
                .flex_row()
                .items_center()
                .gap(px(space::XS))
                .min_w(px(0.0))
                .child(
                    text(move || tr(copy, MessageId::GitRefs))
                        .modern_secondary()
                        .w(px(META_LABEL_WIDTH))
                        .flex_none(),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .flex_wrap()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(space::XS))
                        .child(each(
                            move || {
                                changes
                                    .get()
                                    .map(|changes| changes.refs.clone())
                                    .unwrap_or_default()
                            },
                            String::clone,
                            |reference, _| {
                                let icon = computed(move || ref_icon_for(&reference.get()));
                                let role = computed(move || labels::branch_role(&reference.get()));
                                let label = computed(move || short_ref_name(&reference.get()));
                                labels::ref_pill(
                                    icon.get(),
                                    move || label.get(),
                                    move || role.get(),
                                )
                            },
                        )),
                )
        },
    );

    let size = super::layout::measure();
    let details_pane = ctx.pane.clone();
    let show_details = computed(move || {
        !narrow.get()
            && has_changes.get()
            && details_pane.view() != crate::pane::GitPaneView::Worktree
    });
    let (height, grip) =
        super::layout::divider(&ctx, size, super::layout::Edge::Details, show_details, None);
    let commit_section = view()
        .test_id("git-commit-details")
        .flex_col()
        .flex_none()
        .min_w(px(0.0))
        .overflow_hidden()
        .style_when(move || !narrow.get(), |s| s.h(move || px(height.get())))
        .style_when(move || !has_changes.get(), |s| s.hidden())
        .border_t(px(dimension::BORDER))
        .border_color(style::line_border())
        .child(commit_header)
        .child(
            style::quiet_scroll()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .px(px(space::SM))
                .pb(px(space::SM))
                .gap(px(space::SM))
                .child(
                    text(move || {
                        selected
                            .get()
                            .map(|target| target.commit.subject)
                            .unwrap_or_default()
                    })
                    .modern_type(typography::PROJECT_TITLE)
                    .font_weight(weight::STRONG)
                    .text_color(style::color(ColorRole::Text)),
                )
                .child(when(
                    move || changes.get().is_some_and(|c| !c.body.is_empty()),
                    move || {
                        text(move || {
                            changes
                                .get()
                                .map(|changes| changes.body.clone())
                                .unwrap_or_default()
                        })
                        .modern_secondary()
                    },
                ))
                .child(author_row)
                .child(
                    view()
                        .flex_col()
                        .gap(px(space::XS))
                        .min_w(px(0.0))
                        .child(parents_row)
                        .child(refs_row),
                ),
        );

    let hint = when(
        move || selected.get().is_none(),
        move || {
            view()
                .flex_1()
                .flex_col()
                .items_center()
                .justify_center()
                .px(px(space::MD))
                .child(text(move || tr(copy, MessageId::GitSelectCommitHint)).modern_secondary())
        },
    );
    let expired = when(
        move || selected.get().is_some() && !authority.get() && !loading.get(),
        move || {
            octarium_ui_kit::surface::pane_notice(ColorRole::Warning, move || {
                tr(copy, MessageId::GitCommitSelectionExpired)
            })
        },
    );
    let loading_state = when(
        move || {
            selected.get().is_some() && authority.get() && changes.get().is_none() && loading.get()
        },
        move || octarium_ui_kit::surface::loading_state(move || tr(copy, MessageId::GitLoading)),
    );
    let error_state = when(
        move || {
            selected.get().is_some()
                && authority.get()
                && changes.get().is_none()
                && !loading.get()
                && error.get().is_some()
        },
        {
            let read = read.clone();
            let pane = pane.clone();
            move || {
                let read = read.clone();
                let pane = pane.clone();
                view()
                    .flex_col()
                    .gap(px(space::XS))
                    .px(px(space::SM))
                    .py(px(space::SM))
                    .child(text(move || error.get().unwrap_or_default()).modern_secondary())
                    .child(
                        read_button()
                            .on_press(move || {
                                let action = pane.state().selected.map(GitAction::Changes);
                                if let Some(action) = action {
                                    read(action);
                                } else {
                                    reload.update(|n| *n = n.wrapping_add(1));
                                }
                            })
                            .child(
                                text(move || tr(copy, MessageId::GitDiffRetry)).modern_secondary(),
                            ),
                    )
            }
        },
    );

    view()
        .test_id("git-inspector")
        .relative()
        .on_layout(super::layout::record(size))
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .overflow_hidden()
        .child(hint)
        .child(expired)
        .child(loading_state)
        .child(error_state)
        .child(files_section)
        .child(commit_section)
        .child(grip)
        .into_element()
}

fn ref_icon_for(reference: &str) -> &'static str {
    if reference.starts_with("refs/tags/") {
        "tag"
    } else if reference.starts_with("refs/remotes/") {
        "cloud"
    } else {
        "git-branch"
    }
}

fn short_ref_name(reference: &str) -> String {
    reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/remotes/"))
        .or_else(|| reference.strip_prefix("refs/tags/"))
        .unwrap_or(reference)
        .to_owned()
}

fn line_totals_inline(lines: GitLineStats) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .flex_none()
        .gap(px(space::XS))
        .child(
            text(move || format!("+{}", lines.added))
                .modern_type(typography::SECONDARY)
                .font_weight(weight::EMPHASIS)
                .tabular_nums()
                .text_color(style::color(ColorRole::GitAdded)),
        )
        .child(
            text(move || format!("−{}", lines.removed))
                .modern_type(typography::SECONDARY)
                .font_weight(weight::EMPHASIS)
                .tabular_nums()
                .text_color(style::color(ColorRole::GitDeleted)),
        )
}

fn reactive_lines(lines: impl Fn() -> Option<GitLineStats> + Copy + 'static) -> impl IntoElement {
    let side = move |sign: &'static str, role: ColorRole, count: fn(GitLineStats) -> u64| {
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
