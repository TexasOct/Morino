//! Virtualized unified diff. The opt-in belongs to an immutable file comparison.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_api::git::{GitCommitFile, GitCommitTarget, GitDiffContent};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    design::dimension,
    style::{
        self, ColorRole, ModernStyled, space,
        typography::{self, CODE},
    },
};

use super::{
    GitCopy, Submit, changed_file_icon_for, presentation, read_button, tiled::icon_action, tr,
};
use crate::{
    patch::{self, Kind, Patch, Row},
    reader::{GitAction, GitIntent, GitScope, GitView},
    style::{
        dimension::{
            DIFF_INSPECTOR_HEIGHT, DIFF_LINE_NUMBER_WIDTH, DIFF_PREVIEW_HEIGHT, DIFF_ROW_HEIGHT,
            GIT_PATCH_IDENTITY_MIN, GIT_TOOLBAR_ICON,
        },
        surface::{DIFF_ADD_FILL_ALPHA, DIFF_HEADER_FILL_ALPHA, DIFF_INLINE_HIGHLIGHT_ALPHA},
    },
};

pub(super) struct PatchHeader {
    pub ready: Memo<bool>,
    pub actions: AnyElement,
    /// Secondary identity line shown after the path (for example the comparison
    /// base and target). The patch content decides nothing from it.
    pub detail: Option<Rc<dyn Fn() -> String>>,
}

/// Diff display preferences owned by the caller (and persisted with pane state).
#[derive(Clone, Copy)]
pub(super) struct PatchPrefs {
    pub wrap: Signal<bool>,
    pub split: Signal<bool>,
    pub ignore: Signal<bool>,
}

pub(super) fn patch_parts(
    model: Prop<GitView>,
    copy: GitCopy,
    maximized: Option<Memo<bool>>,
    submit: Submit,
    show_files: Signal<bool>,
    attached: Option<PatchHeader>,
    prefs: Option<PatchPrefs>,
) -> (View, View, Memo<bool>) {
    let preview = attached.is_some();
    let ready = attached.as_ref().map(|header| header.ready);
    let detail = attached.as_ref().and_then(|header| header.detail.clone());
    let wrap = prefs.map_or_else(|| signal(false), |prefs| prefs.wrap);
    let layout = signal(None::<bool>);
    let split = computed(move || {
        if let Some(prefs) = prefs {
            return prefs.split.get();
        }
        layout.get().unwrap_or_else(|| {
            // An attached preview stays unified by default, even in a maximized tile.
            !preview && maximized.is_some_and(|m| m.get())
        })
    });
    let native = computed(move || split.get() || wrap.get());
    let ignore_signal = prefs.map_or_else(
        || signal(model.with(|m| m.diff_ignores_whitespace)),
        |prefs| prefs.ignore,
    );
    let ignore = computed(move || ignore_signal.get());
    let _ = &model;
    let allowed = signal(None::<(GitScope, GitCommitTarget, GitCommitFile, bool)>);
    let input = computed(move || {
        model.with(|m| {
            let git = m;
            let diff = git.diff.as_ref()?;
            if let Some(ready) = ready {
                let target = git.target.as_ref()?;
                if !ready.get()
                    || diff.oid != target.commit.oid
                    || diff.base != target.comparison_base()
                    || !git
                        .changes
                        .as_ref()
                        .is_some_and(|c| c.files.contains(&diff.file))
                {
                    return None;
                }
            }
            Some(diff.clone())
        })
    });
    let key = computed(move || {
        input.with(|diff| {
            model.with(|m| {
                Some((
                    m.scope.clone()?,
                    m.target.clone()?,
                    diff.as_ref()?.file.clone(),
                    ignore.get(),
                ))
            })
        })
    });
    let expanded = computed(move || key.get().is_some() && allowed.get() == key.get());
    let parsed = computed(move || {
        input.with(|diff| {
            let text = match &diff.as_ref()?.content {
                GitDiffContent::Text(text) => text,
                GitDiffContent::Sides { patch, .. } => patch,
                _ => return None,
            };
            Some(patch::parse_hunks(text, expanded.get()))
        })
    });
    let show_native = computed(move || {
        native.get()
            && !expanded.get()
            && parsed.with(|p| p.as_ref().is_some_and(|p| !p.limited && !p.rows.is_empty()))
    });
    // A tile gives the diff a definite height, so the native diff fills the
    // card and scrolls itself. A preview and the inspector keep their own
    // fixed height (the inspector scrolls the whole commit).
    let fills = computed(move || !preview && maximized.is_some() && show_native.get());
    let has_patch = computed(move || input.with(Option::is_some));
    let toolbar_width = signal(0.0_f32);
    let required_width = GIT_PATCH_IDENTITY_MIN
        + (dimension::COMPACT_CONTROL_HEIGHT + space::XS)
            * if preview {
                7.0
            } else if maximized.is_some() {
                5.0
            } else {
                4.0
            }
        + if preview {
            (space::SM + dimension::BORDER) * 2.0
        } else {
            0.0
        };
    let stacked = computed(move || has_patch.get() && toolbar_width.get() < required_width);
    let identity_type = style::ui_type(typography::TAB);
    let identity = view()
        .flex_row()
        .items_center()
        .gap(px(space::XS))
        .flex_1()
        .min_w(px(0.0))
        .min_h(move || px(dimension::COMPACT_CONTROL_HEIGHT.max(identity_type().line_height)))
        .style_when(move || stacked.get(), |s| s.flex_none().w_full())
        .child(when(
            move || maximized.is_some(),
            move || {
                icon_action("panel-left", copy, MessageId::GitToggleFileList)
                    .selected(move || show_files.get())
                    .disabled(move || ready.is_some_and(|ready| !ready.get()))
                    .on_press(move || show_files.update(|v| *v = !*v))
            },
        ))
        .child(when(
            move || input.with(|d| d.is_some()),
            move || {
                changed_file_icon_for(move || {
                    input.with(|d| {
                        d.as_ref()
                            .map(|d| String::from_utf8_lossy(d.file.path.as_bytes()).into_owned())
                            .unwrap_or_default()
                    })
                })
            },
        ))
        .child(
            text(move || {
                input.with(|d| {
                    d.as_ref()
                        .map(|d| String::from_utf8_lossy(d.file.path.as_bytes()).into_owned())
                        .unwrap_or_default()
                })
            })
            .truncate()
            .min_w(px(0.0))
            .flex_1()
            .modern_type(typography::TAB)
            .text_color(style::color(ColorRole::Body)),
        )
        .children(detail.clone().map(|detail| {
            text(move || detail())
                .truncate()
                .flex_none()
                .max_w(relative(0.4))
                .modern_secondary()
        }));
    let actions = view()
        .flex_row()
        .items_center()
        .flex_none()
        .gap(px(space::XS))
        .style_when(
            move || stacked.get(),
            |s| s.w_full().justify_end().flex_wrap(),
        )
        .child(
            view()
                .flex_row()
                .flex_none()
                .gap(px(space::XS))
                .style_when(move || preview && !has_patch.get(), |s| s.hidden())
                .child(style::toolbar_copy_action(
                    GIT_TOOLBAR_ICON,
                    move || tr(copy, MessageId::GitDiffCopyPath),
                    move || {
                        if let Some(diff) = input.get_untracked() {
                            drop(nsh_core::element::set_clipboard_text(
                                String::from_utf8_lossy(diff.file.path.as_bytes()).into_owned(),
                            ));
                            true
                        } else {
                            false
                        }
                    },
                ))
                .child(
                    icon_action("space", copy, MessageId::GitDiffIgnoreWhitespace)
                        .selected(move || ignore.get())
                        .disabled(move || !has_patch.get() || model.with(|m| m.loading))
                        .on_press(move || {
                            if !has_patch.get_untracked() {
                                return;
                            }
                            let request = model.with_untracked(|m| {
                                let git = m;
                                Some((
                                    git.scope.clone()?,
                                    git.generation,
                                    git.target.clone()?,
                                    git.diff.as_ref()?.file.clone(),
                                ))
                            });
                            if let Some((scope, generation, target, file)) = request {
                                let next = !ignore.get_untracked();
                                ignore_signal.set(next);
                                let _ = submit(GitIntent {
                                    scope,
                                    generation,
                                    action: GitAction::Diff(target, file, next),
                                });
                            }
                        }),
                )
                .child(
                    icon_action("wrap-text", copy, MessageId::GitDiffWrap)
                        .selected(move || wrap.get())
                        .on_press(move || wrap.update(|v| *v = !*v)),
                )
                .child(
                    icon_action("columns-2", copy, MessageId::GitDiffSplit)
                        .selected(move || split.get())
                        .on_press(move || {
                            let next = !split.get_untracked();
                            if let Some(prefs) = prefs {
                                prefs.split.set(next);
                            } else {
                                layout.set(Some(next));
                            }
                        }),
                ),
        )
        .children(attached.map(|header| header.actions));
    let toolbar = view()
        .test_id("git-patch-toolbar")
        .flex_row()
        .flex_none()
        .items_center()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .on_layout(move |frame: &Bounds<Points>| toolbar_width.set(frame.size.width.0))
        .style_when(move || stacked.get(), |s| s.flex_col())
        .child(identity)
        .child(actions);
    let body = view()
        .flex_col()
        .min_w(px(0.0))
        .gap(px(space::XS))
        .style_when(move || fills.get(), |s| s.flex_1().min_h(px(0.0)))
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
                        input.with(|d| match &d.as_ref()?.content {
                            GitDiffContent::Text(patch) | GitDiffContent::Sides { patch, .. } => {
                                Some(patch.clone().into())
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
                        input.with(|diff| {
                            Some(
                                String::from_utf8_lossy(diff.as_ref()?.file.path.as_bytes())
                                    .into_owned()
                                    .into(),
                            )
                        })
                    })
                    .soft_wrap(move || wrap.get())
                    .style_when(move || fills.get(), |s| s.flex_1().min_h(px(0.0)))
                    .style_when(
                        move || !fills.get(),
                        |s| {
                            s.h(px(if preview {
                                DIFF_PREVIEW_HEIGHT
                            } else {
                                DIFF_INSPECTOR_HEIGHT
                            }))
                        },
                    )
                    .test_id("git-diff-native")
                    .w_full()
            },
        ))
        .child(when(
            move || parsed.with(|p| p.as_ref().is_some_and(|p| p.limited)),
            move || {
                view()
                    .flex_col()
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
            move || parsed.with(Option::is_none),
            move || {
                text(move || {
                    input.with(|d| {
                        d.as_ref()
                            .map_or_else(String::new, |d| presentation::diff_text(&d.content, copy))
                    })
                })
                .modern_secondary()
            },
        ))
        .child(
            list(
                move || {
                    parsed.with(|p| {
                        p.as_ref().map_or(
                            0,
                            |p: &Patch| {
                                if show_native.get() { 0 } else { p.rows.len() }
                            },
                        )
                    })
                },
                move |position| {
                    let bound = computed(move || {
                        parsed.with(|p| p.as_ref()?.rows.get(position.index()).cloned())
                    });
                    view()
                        .min_w(px(0.0))
                        .child(dynamic(move || bound.get().map(|row| patch_row(&row))))
                },
            )
            .viewport(ListViewport::Parent)
            .estimated_item_size(px(DIFF_ROW_HEIGHT))
            .w_full(),
        );
    (toolbar, body, has_patch)
}

pub(super) fn patch_row(row: &Row) -> impl IntoElement + use<> {
    let ink = match row.kind {
        Kind::Add => ColorRole::GitAdded,
        Kind::Delete => ColorRole::GitDeleted,
        Kind::Header => ColorRole::Link,
        Kind::Context | Kind::Note => ColorRole::Text,
    };
    let background = match row.kind {
        Kind::Add | Kind::Delete => style::tint(ink, DIFF_ADD_FILL_ALPHA),
        Kind::Header => style::tint(ink, DIFF_HEADER_FILL_ALPHA),
        _ => style::tint(ink, 0.0),
    };
    let label = |line: Option<u64>| {
        text(line.map(|line| line.to_string()).unwrap_or_default())
            .modern_type(CODE)
            .font_family("monospace")
            .tabular_nums()
            .text_color(style::color(ColorRole::Quiet))
            .w(px(DIFF_LINE_NUMBER_WIDTH))
            .flex_none()
    };
    let mut pieces = Vec::new();
    let prefix = match row.kind {
        Kind::Add => "+",
        Kind::Delete => "-",
        Kind::Context => " ",
        _ => "",
    };
    // Shape one paragraph so whitespace at the boundary of an inline highlight
    // retains its advance, rather than becoming trailing space of a flex child.
    let piece = |value: &str, changed: bool| {
        text(value.replace('\t', "    ")).when(changed, |s| {
            s.bg(style::tint(ink, DIFF_INLINE_HIGHLIGHT_ALPHA))
        })
    };
    if !prefix.is_empty() {
        pieces.push(piece(prefix, false));
    }
    let mut position = 0;
    for span in &row.inline {
        if position < span.start {
            pieces.push(piece(&row.text[position..span.start], false));
        }
        pieces.push(piece(&row.text[span.clone()], true));
        position = span.end;
    }
    if position < row.text.len() {
        pieces.push(piece(&row.text[position..], false));
    }
    let contents = view().flex_1().min_w(px(0.0)).overflow_hidden().child(
        text("")
            .modern_type(CODE)
            .font_family("monospace")
            .text_color(style::color(ink))
            .whitespace_nowrap()
            .children(pieces),
    );
    view()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .w_full()
        .h(px(DIFF_ROW_HEIGHT))
        .bg(background)
        .child(label(row.old))
        .child(label(row.new))
        .child(contents)
}
