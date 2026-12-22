//! Read-only presentation: no repository commands or mutable path targets.
use nsh_core::prelude::*;
use octarium_api::git::GitDiffContent;
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, space};

use super::status::{self, Group};
use super::{GitCopy, GitView, changed_file_icon, changes, count, head, tr};

pub(super) fn status(model: Prop<GitView>, copy: GitCopy) -> impl IntoElement {
    // One fold set for the whole pane: a directory the reader collapsed stays
    // collapsed in every group it appears in.
    let folded = signal(std::collections::BTreeSet::<String>::new());
    view()
        .flex_col()
        .gap(px(space::SM))
        .min_w(px(0.0))
        .child(when(
            move || head::clean(model),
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
        .children(Group::ALL.map(|group| {
            let expanded = signal(true);
            let paths = computed(move || {
                model.with(|m| {
                    m.displayed_status()
                        .map(|status| status::rows(&status.paths, group))
                        .unwrap_or_default()
                })
            });
            let tree_rows = computed(move || {
                let rows = paths.with(|rows| rows.clone());
                changes::rows_of(
                    rows.into_iter().map(|row| {
                        (
                            String::from_utf8_lossy(row.path.as_bytes()).into_owned(),
                            row.change,
                            row.lines,
                        )
                    }),
                    &folded.get(),
                )
            });
            view()
                .flex_col()
                .min_w(px(0.0))
                .style_when(move || paths.with(Vec::is_empty), |s| s.hidden())
                .child(octarium_ui_kit::row::collapsible_header(
                    move || expanded.get(),
                    move || count(copy, group.title(), paths.with(Vec::len)),
                    move || expanded.update(|open| *open = !*open),
                ))
                .child(
                    list(
                        move || tree_rows.with(Vec::len),
                        move |position| {
                            let bound = computed(move || {
                                tree_rows.with(|rows| rows.get(position.index()).cloned())
                            });
                            view().w_full().min_w(px(0.0)).child(each(
                                move || bound.get().into_iter().collect::<Vec<_>>(),
                                move |row| (group, row.key.clone()),
                                move |row, _| status_row(row, folded, copy),
                            ))
                        },
                    )
                    .viewport(ListViewport::Parent)
                    .estimated_item_size(px(dimension::FILE_TREE_ROW_HEIGHT))
                    .w_full()
                    .min_w(px(0.0))
                    .keys(move || {
                        tree_rows.with(|rows| {
                            rows.iter()
                                .map(|row| (group, row.key.clone()))
                                .collect::<Vec<_>>()
                        })
                    })
                    .style_when(move || !expanded.get(), |s| s.hidden()),
                )
        }))
}

/// A changed path uses file-tree guides and icons. Status stays on the name
/// and accessible label, not on the decorative file icon.
fn status_row(
    row: ReadSignal<changes::ChangeRow>,
    folded: Signal<std::collections::BTreeSet<String>>,
    copy: GitCopy,
) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .min_w(px(0.0))
        .h(move || {
            px(if style::is_mobile_layout() {
                dimension::MOBILE_ROW_HEIGHT
            } else {
                dimension::FILE_TREE_ROW_HEIGHT
            })
        })
        .child(dynamic(move || style::git_tree_guides(row.get().depth)))
        .child(when(move || row.get().directory, {
            move || {
                // A folder is tinted with the strongest status below it, so a
                // folded folder still tells the reader it holds changes.
                let tone =
                    move || style::color(row.get().change.map_or(ColorRole::Link, status::tone));
                style::files_tree_row()
                    .flex_1()
                    .min_w(px(0.0))
                    .role(AccessibilityRole::Button)
                    .accessibility_state(move || nsh_core::AccessibilityState {
                        expanded: Some(row.get().expanded),
                        ..nsh_core::AccessibilityState::default()
                    })
                    .child(
                        style::tree_disclosure_slot()
                            .child(style::tree_disclosure_chevron(move || row.get().expanded)),
                    )
                    .child(
                        nsh_core::element::svg(move || {
                            nsh_core::element::ImageSrc::svg_markup(
                                octarium_ui_kit::icons::markup(if row.get().expanded {
                                    "folder-open"
                                } else {
                                    "folder"
                                })
                                .unwrap_or_default(),
                            )
                        })
                        .size(px(dimension::FILE_TREE_ICON))
                        .style_when(style::is_touch_layout, |s| {
                            s.size(px(dimension::MOBILE_ICON_MD))
                        })
                        .text_color(tone)
                        .flex_none(),
                    )
                    .child(
                        text(move || row.get().name.clone())
                            .text_color(style::color(style::ColorRole::Muted))
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate(),
                    )
                    // Folded, the row carries what the hidden children add and
                    // remove; expanded, each child shows its own.
                    .child(when(
                        move || !row.get().expanded,
                        move || line_stats(move || row.get().lines),
                    ))
                    .on_press(move || {
                        let key = row.get_untracked().key;
                        let mut next = folded.get_untracked();
                        if !next.remove(&key) {
                            next.insert(key);
                        }
                        folded.set(next);
                    })
            }
        }))
        .child(when(move || !row.get().directory, {
            move || {
                style::files_tree_row()
                    .flex_1()
                    .min_w(px(0.0))
                    .role(AccessibilityRole::Text)
                    .label(move || {
                        let row = row.get();
                        format!(
                            "{} · {}",
                            tr(copy, status::change_label(row.change.unwrap_or_default())),
                            row.key
                        )
                    })
                    .child(style::tree_disclosure_slot())
                    .child(changed_file_icon())
                    .child(
                        text(move || row.get().name.clone())
                            .text_color(move || {
                                style::color(
                                    row.get()
                                        .change
                                        .map_or(style::ColorRole::Body, status::tone),
                                )
                            })
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate(),
                    )
                    .child(line_stats(move || row.get().lines))
            }
        }))
}

/// Render only nonzero stats, flush right even for a one-sided diff.
fn line_stats(
    lines: impl Fn() -> Option<octarium_api::git::GitLineStats> + Copy + 'static,
) -> impl IntoElement {
    let side = move |sign, role, count: fn(octarium_api::git::GitLineStats) -> u64| {
        let value = move || lines().map_or(0, count);
        when(
            move || value() > 0,
            move || {
                text(move || format!("{sign}{}", value()))
                    .modern_secondary()
                    .style_when(style::is_touch_layout, |s| {
                        s.modern_type(style::typography::MOBILE_META)
                    })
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
        .child(side('+', style::ColorRole::GitAdded, |n| n.added))
        .child(side('−', style::ColorRole::GitDeleted, |n| n.removed))
}

pub(super) fn diff_text(content: &GitDiffContent, copy: GitCopy) -> String {
    match content {
        GitDiffContent::Text(patch) | GitDiffContent::Sides { patch, .. } => patch.clone(),
        GitDiffContent::Binary {
            before_bytes,
            after_bytes,
        } => format!(
            "{}\n{before_bytes} → {after_bytes}",
            tr(copy, MessageId::GitDiffBinary)
        ),
        GitDiffContent::TooLarge {
            actual_bytes,
            limit,
        } => copy.with(|i18n| {
            i18n.borrow_mut().tr(
                MessageId::GitDiffLimit,
                &[
                    ("count", UiValue::Unsigned(*actual_bytes)),
                    ("window", UiValue::Unsigned(*limit)),
                ],
            )
        }),
        GitDiffContent::UnsupportedEncoding => tr(copy, MessageId::GitDiffEncoding),
        GitDiffContent::Submodule => tr(copy, MessageId::GitDiffSubmodule),
        GitDiffContent::MetadataOnly => tr(copy, MessageId::GitDiffMetadata),
        GitDiffContent::Conflict => tr(copy, MessageId::GitDiffConflict),
        GitDiffContent::Unsupported => tr(copy, MessageId::GitDiffUnsupported),
    }
}
