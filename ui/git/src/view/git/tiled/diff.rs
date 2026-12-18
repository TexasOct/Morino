//! Diff preview shown below the commit log (or as the narrow diff stage).
//! Reading is coordinated by the pane's single read effect; this module only
//! renders the accepted comparison and forwards explicit user choices.

use std::rc::Rc;

use nsh_base::resize_handle;
use nsh_core::{geometry::Axis, prelude::*};
use octarium_api::git::GitCommitFile;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    design::dimension,
    style::{self, ModernStyled, space},
};

use super::super::{
    head,
    patch_view::{PatchHeader, PatchPrefs, patch_parts},
    tr,
};
use super::{TileContext, icon_action};
use crate::pane::GitHistoryFile;

const DEFAULT_HEIGHT: f32 = 260.0;
const MIN_HEIGHT: f32 = 96.0;
const MAX_HEIGHT: f32 = 680.0;

fn clamp_height(value: f32) -> f32 {
    value.clamp(MIN_HEIGHT, MAX_HEIGHT)
}

pub(super) fn preview(ctx: TileContext, narrow: Memo<bool>) -> AnyElement {
    let active = computed({
        let pane = ctx.pane.clone();
        move || pane.state().view == crate::pane::GitPaneView::Graph
    });
    view()
        .child(when(
            move || active.get(),
            move || preview_inner(ctx.clone(), narrow),
        ))
        .into_element()
}

fn preview_inner(ctx: TileContext, narrow: Memo<bool>) -> AnyElement {
    let pane = ctx.pane.clone();
    let model = ctx.model;
    let copy = ctx.copy;
    let submit = ctx.submit;
    let reload = ctx.reload;
    let blocked = ctx.blocked;

    let open = computed({
        let pane = pane.clone();
        move || pane.state().preview_open
    });
    let selected = computed({
        let pane = pane.clone();
        move || pane.state().selected
    });
    let history = computed({
        let pane = pane.clone();
        move || {
            let selected = selected.get()?;
            pane.state()
                .files
                .history
                .filter(|history| history.target == selected)
        }
    });
    let selected_changes = computed(move || {
        let target = selected.get()?;
        model.with(|m| {
            (m.target.as_ref() == Some(&target))
                .then(|| m.changes.clone())
                .flatten()
        })
    });
    let changes = computed(move || {
        let history = history.get()?;
        selected_changes.get().filter(|changes| {
            changes.commit == history.target.commit
                && changes.base == history.target.comparison_base()
                && changes.files.contains(&history.file)
        })
    });
    let ready = computed(move || changes.get().is_some());
    let files = computed(move || {
        changes
            .get()
            .map(|changes| changes.files.clone())
            .unwrap_or_default()
    });
    let index = computed(move || {
        let history = history.get()?;
        files.with(|files| files.iter().position(|file| file == &history.file))
    });
    let loading = computed(move || model.with(|m| m.loading));
    let error = computed(move || model.with(|m| m.error.clone()));
    let diff_missing = computed(move || {
        let history = history.get();
        let target = history.as_ref().map(|history| history.target.clone());
        model.with(|m| {
            let Some(target) = target else {
                return false;
            };
            !m.loading
                && m.target.as_ref() == Some(&target)
                && m.diff.as_ref().is_none_or(|diff| {
                    let file = history.as_ref().map(|history| history.file.clone());
                    file.is_some_and(|file| diff.oid != target.commit.oid || diff.file != file)
                })
        })
    });

    let wrap = signal(pane.state().diff_wrap);
    let split = signal(pane.state().diff_split);
    let ignore = signal(pane.state().ignore_whitespace);
    // Persist display preferences with the pane state; comparing first keeps
    // the write from re-triggering this effect forever.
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

    let pick = {
        let pane = pane.clone();
        Rc::new(move |file: GitCommitFile| {
            let target = pane.state().selected;
            if let Some(target) = target {
                pane.update(|pane| {
                    pane.files.history = Some(GitHistoryFile { target, file });
                    pane.preview_open = true;
                });
            }
        })
    };
    let step: Rc<dyn Fn(bool)> = {
        let pick = pick.clone();
        Rc::new(move |older: bool| {
            let files = files.with(|files| files.clone());
            let Some(index) = index.get_untracked() else {
                return;
            };
            let next = if older {
                index.checked_add(1)
            } else {
                index.checked_sub(1)
            };
            if let Some(file) = next.and_then(|next| files.get(next).cloned()) {
                pick(file);
            }
        })
    };
    let has_previous = computed(move || index.get().is_some_and(|index| index > 0));
    let has_next = computed(move || {
        index
            .get()
            .is_some_and(|index| index + 1 < files.with(Vec::len))
    });

    let maximized = computed({
        let pane = pane.clone();
        move || pane.state().preview_maximized
    });
    let toggle_maximized = {
        let pane = pane.clone();
        Rc::new(move || pane.update(|pane| pane.preview_maximized = !pane.preview_maximized))
            as Rc<dyn Fn()>
    };
    let close = {
        let pane = pane.clone();
        Rc::new(move || {
            pane.update(|pane| {
                pane.preview_open = false;
                pane.preview_maximized = false;
            })
        }) as Rc<dyn Fn()>
    };
    let actions = view()
        .flex_row()
        .items_center()
        .flex_none()
        .gap(px(space::XXS))
        .child(
            icon_action("arrow-up", copy, MessageId::GitPreviousFile)
                .disabled(move || blocked.get() || !has_previous.get())
                .disabled_style(|s| s.opacity(1.0))
                .on_press({
                    let step = step.clone();
                    move || step(false)
                }),
        )
        .child(
            icon_action("arrow-down", copy, MessageId::GitNextFile)
                .disabled(move || blocked.get() || !has_next.get())
                .disabled_style(|s| s.opacity(1.0))
                .on_press({
                    let step = step.clone();
                    move || step(true)
                }),
        )
        .child(
            icon_action("maximize", copy, MessageId::GitMaximizePreview)
                .style_when(move || maximized.get(), |s| s.hidden())
                .on_press({
                    let toggle_maximized = toggle_maximized.clone();
                    move || {
                        if !blocked.get_untracked() {
                            toggle_maximized();
                        }
                    }
                }),
        )
        .child(
            icon_action("minimize", copy, MessageId::GitRestorePreview)
                .style_when(move || !maximized.get(), |s| s.hidden())
                .on_press({
                    let toggle_maximized = toggle_maximized.clone();
                    move || {
                        if !blocked.get_untracked() {
                            toggle_maximized();
                        }
                    }
                }),
        )
        .child(
            icon_action("close", copy, MessageId::GitClosePreview).on_press({
                let close = close.clone();
                move || {
                    if !blocked.get_untracked() {
                        close();
                    }
                }
            }),
        )
        .into_element();

    let detail: Rc<dyn Fn() -> String> = {
        Rc::new(move || {
            let Some(history) = history.get() else {
                return String::new();
            };
            let base = history
                .target
                .comparison_base()
                .map(|oid| head::short_oid(&oid))
                .unwrap_or_else(|| tr(copy, MessageId::GitEmptyTree));
            format!("{base} → {}", head::short_oid(&history.target.commit.oid))
        })
    };

    let show_files = signal(false);
    let (toolbar, patch, has_patch) = patch_parts(
        model,
        copy,
        None,
        submit,
        show_files,
        Some(PatchHeader {
            ready,
            actions,
            detail: Some(detail),
        }),
        Some(PatchPrefs {
            wrap,
            split,
            ignore,
        }),
    );

    let height = computed({
        let pane = pane.clone();
        move || clamp_height(pane.state().diff_height.unwrap_or(DEFAULT_HEIGHT))
    });
    let drag_origin = signal(None::<f32>);
    let on_height = {
        let pane = pane.clone();
        move |offset: f32, finish: bool| {
            if let Some(origin) = drag_origin.get_untracked() {
                let next = clamp_height(origin - offset);
                pane.update(|pane| pane.diff_height = Some(next));
            }
            if finish {
                drag_origin.set(None);
            }
        }
    };
    let handle = when(move || !narrow.get() && !maximized.get(), {
        let pane = pane.clone();
        move || {
            let pane = pane.clone();
            view()
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .top(px(-dimension::RESIZE_HANDLE / 2.0))
                .h(px(dimension::RESIZE_HANDLE))
                .z_index(4)
                .child(
                    resize_handle()
                        .axis(Axis::Vertical)
                        .h(px(dimension::RESIZE_HANDLE))
                        .disabled(move || blocked.get())
                        .disabled_style(|s| s.opacity(1.0))
                        .on_drag_start(move || {
                            drag_origin
                                .set(Some(pane.state().diff_height.unwrap_or(DEFAULT_HEIGHT)));
                        })
                        .on_drag_move({
                            let on_height = on_height.clone();
                            move |offset: &Points| on_height(offset.0, false)
                        })
                        .on_drag_end({
                            let on_height = on_height.clone();
                            move |offset: &Points| on_height(offset.0, true)
                        }),
                )
        }
    });

    let placeholder_header = view()
        .flex_row()
        .items_center()
        .gap(px(space::XS))
        .px(px(space::SM))
        .py(px(space::XS))
        .border_b(px(dimension::BORDER))
        .border_color(style::line_border())
        .child(
            text(move || {
                selected
                    .get()
                    .map(|_target| tr(copy, MessageId::GitTileCommit))
                    .unwrap_or_default()
            })
            .modern_secondary()
            .flex_1()
            .min_w(px(0.0))
            .truncate(),
        )
        .child(
            icon_action("maximize", copy, MessageId::GitMaximizePreview)
                .style_when(move || maximized.get(), |s| s.hidden())
                .on_press({
                    let toggle_maximized = toggle_maximized.clone();
                    move || {
                        if !blocked.get_untracked() {
                            toggle_maximized();
                        }
                    }
                }),
        )
        .child(
            icon_action("minimize", copy, MessageId::GitRestorePreview)
                .style_when(move || !maximized.get(), |s| s.hidden())
                .on_press({
                    let toggle_maximized = toggle_maximized.clone();
                    move || {
                        if !blocked.get_untracked() {
                            toggle_maximized();
                        }
                    }
                }),
        )
        .child(
            icon_action("close", copy, MessageId::GitClosePreview).on_press({
                let close = close.clone();
                move || {
                    if !blocked.get_untracked() {
                        close();
                    }
                }
            }),
        )
        .into_element();

    let placeholder = view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .style_when(move || ready.get(), |s| s.hidden())
        .child(placeholder_header)
        .child(
            view()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(space::XS))
                .px(px(space::MD))
                .child(when(
                    move || loading.get(),
                    move || {
                        octarium_ui_kit::surface::loading_state(move || {
                            tr(copy, MessageId::GitLoading)
                        })
                    },
                ))
                .child(when(
                    move || {
                        !loading.get()
                            && selected_changes
                                .get()
                                .is_some_and(|changes| changes.files.is_empty())
                    },
                    move || text(move || tr(copy, MessageId::GitNoChangedFiles)).modern_secondary(),
                ))
                .child(when(
                    move || !loading.get() && error.get().is_some(),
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
                                .child(
                                    text(move || tr(copy, MessageId::GitDiffRetry))
                                        .modern_secondary(),
                                ),
                            )
                    },
                )),
        );

    let patch_body = view()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .style_when(move || !ready.get() || !has_patch.get(), |s| s.hidden())
        .child(
            style::quiet_scroll()
                .flex_1()
                .min_h(px(0.0))
                .child(patch.px(px(space::SM))),
        );
    let waiting = view()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .style_when(move || !ready.get() || has_patch.get(), |s| s.hidden())
        .child(when(
            move || !diff_missing.get() && loading.get(),
            move || {
                octarium_ui_kit::surface::loading_state(move || tr(copy, MessageId::GitLoading))
            },
        ))
        .child(when(
            move || diff_missing.get() && error.get().is_some(),
            move || text(move || error.get().unwrap_or_default()).modern_secondary(),
        ));

    view()
        .test_id("git-diff-preview")
        .relative()
        .flex_col()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .border_t(px(dimension::BORDER))
        .border_color(style::line_border())
        .bg(style::wash_surface())
        .style_when(move || !open.get(), |s| s.hidden())
        .style_when(move || narrow.get() || maximized.get(), |s| s.flex_1())
        .style_when(
            move || !narrow.get() && !maximized.get(),
            |s| s.flex_none().h(move || px(height.get())),
        )
        .child(handle)
        .child(
            toolbar
                .px(px(space::SM))
                .py(px(space::XS))
                .border_b(px(dimension::BORDER))
                .border_color(style::line_border())
                .style_when(move || !ready.get(), |s| s.hidden()),
        )
        .child(patch_body)
        .child(waiting)
        .child(placeholder)
        .into_element()
}
