//! The retained navigator's workspace rows and view controls.
use std::{cell::RefCell, rc::Rc};

use nsh_core::prelude::*;
use octarium_i18n::{I18n, message::MessageId};
use octarium_ui_theme::{
    occlusion::TooltipContent,
    style::{
        self, ColorRole, ModernStyled, StatusLight, dimension, shape, space, typography, weight,
    },
};

use super::{
    binding::{Mode, Row},
    summary,
};

#[cfg(test)]
mod tests;

type Copy = ReadSignal<Rc<RefCell<I18n>>>;

fn tr(copy: Copy, id: MessageId) -> String {
    copy.with(|i18n| i18n.borrow_mut().tr(id, &[]))
}

pub(super) fn hint(value: impl Fn() -> String + 'static) -> TooltipContent {
    octarium_ui_component::menu::tooltip(value)
}

pub(super) const TOOLBAR_HEIGHT: f32 = dimension::TITLEBAR_ACTION;

pub(super) fn toolbar_icon(icon: &str) -> nsh_base::ButtonElement {
    octarium_ui_component::button::toolbar_icon_button(icon, TOOLBAR_HEIGHT)
}

pub(super) fn view_switcher(
    mode: Signal<Mode>,
    compact: Memo<bool>,
    copy: Copy,
) -> impl IntoElement {
    const INSET: f32 = space::XXS + dimension::BORDER;
    let option = move |value, icon, label| {
        view().tooltip(hint(move || tr(copy, label))).child(
            style::ghost_icon(icon)
                .w(px(dimension::DIALOG_CLOSE))
                .h(px(TOOLBAR_HEIGHT - 2.0 * INSET))
                .style_when(
                    move || compact.get(),
                    |s| {
                        s.w(px(dimension::MOBILE_TOUCH))
                            .h(px(dimension::MOBILE_TOUCH))
                    },
                )
                .rounded(px(shape::INLINE))
                .selected(move || mode.get() == value)
                .accessibility_label(move || Some(tr(copy, label).into()))
                .on_press(move || mode.set(value)),
        )
    };
    octarium_ui_component::control::segmented_track()
        .test_id("sidebar-view-switcher")
        .flex_none()
        .h(px(TOOLBAR_HEIGHT))
        .style_when(
            move || compact.get(),
            |s| {
                s.h(px(dimension::MOBILE_TOUCH + 2.0 * INSET))
                    .bg(style::surface_fill(style::SurfaceRole::Card))
            },
        )
        .gap(px(space::XXS))
        .p(px(INSET))
        .child(option(
            Mode::Projects,
            "folder",
            MessageId::NavigatorViewProjects,
        ))
        .child(option(
            Mode::Activity,
            "list",
            MessageId::NavigatorViewActivity,
        ))
}

pub(super) fn section_heading(row: ReadSignal<Row>, copy: Copy) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(dimension::SIDEBAR_ROW_GAP))
        .pt(px(14.0))
        .pb(px(5.0))
        .pl(px(dimension::SIDEBAR_ROW_INSET_X + dimension::SELECTED_MARK))
        .text_color(style::color(ColorRole::Quiet))
        .child(dynamic(move || {
            let (icon, tone) = match status(row) {
                StatusLight::Error => ("triangle-alert", ColorRole::Danger),
                StatusLight::Running => ("circle-gauge", ColorRole::Accent),
                StatusLight::Done => ("circle-check-big", ColorRole::Success),
                StatusLight::Normal => ("circle-check", ColorRole::Quiet),
            };
            view()
                .w(px(dimension::ICON))
                .items_center()
                .justify_center()
                .child(
                    style::icon(icon)
                        .w(px(13.0))
                        .h(px(13.0))
                        .text_color(style::color(tone)),
                )
        }))
        .child(text(move || tr(copy, summary::message(status(row)))).modern_secondary())
}

fn status(row: ReadSignal<Row>) -> StatusLight {
    row.with(|row| {
        row.summary
            .as_ref()
            .map_or(StatusLight::Normal, |summary| summary.status)
    })
}

pub(super) fn new_workspace(copy: Copy) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .w_full()
        .min_w(px(0.0))
        .gap(px(dimension::SIDEBAR_ROW_GAP))
        .child(
            style::icon("plus")
                .flex_none()
                .text_color(style::color(ColorRole::Accent)),
        )
        .child(
            text(move || tr(copy, MessageId::WorkspaceDraftOpen))
                .flex_1()
                .min_w(px(0.0))
                .truncate(),
        )
}

pub(super) fn row_content(row: ReadSignal<Row>, project: bool, copy: Copy) -> impl IntoElement {
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(space::XXS))
        .child(
            view()
                .flex_row()
                .w_full()
                .min_w(px(0.0))
                .items_center()
                .gap(px(7.0))
                .child(if project {
                    dynamic(move || {
                        let icon = if row.with(|row| row.expanded) {
                            "folder-open"
                        } else {
                            "folder"
                        };
                        style::icon(icon)
                            .w(px(14.0))
                            .h(px(14.0))
                            .flex_none()
                            .text_color(style::color(ColorRole::Quiet))
                    })
                    .into_element()
                } else {
                    view().hidden().into_element()
                })
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .tooltip(hint(move || row.with(|row| row.title.clone())))
                        .child(
                            text(move || row.with(|row| row.title.clone()))
                                .w_full()
                                .style_when(move || project, |s| s.font_weight(weight::EMPHASIS))
                                .truncate(),
                        ),
                )
                .child(when(
                    move || !project,
                    move || {
                        view()
                            .flex_row()
                            .flex_none()
                            .items_center()
                            .gap(px(dimension::SIDEBAR_STATUS_GAP))
                            .child(status_light(row, copy))
                            .child(each(
                                move || {
                                    row.with(|r| {
                                        r.summary
                                            .as_ref()
                                            .map(|s| s.agents.clone())
                                            .unwrap_or_default()
                                    })
                                },
                                |mark| mark.key,
                                |mark, _| {
                                    octarium_ui_theme::brand::mark_icon(mark.get_untracked())
                                        .w(px(13.0))
                                        .h(px(13.0))
                                },
                            ))
                    },
                )),
        )
        .child(when(move || !project, move || metadata(row, copy)))
}

/// The row's status light keeps a fixed slot next to the agent marks. The same three states as a session
/// tab; the accessible name carries the meaning the light alone cannot.
fn status_light(row: ReadSignal<Row>, copy: Copy) -> impl IntoElement {
    let light = computed(move || status(row));
    view()
        .flex_none()
        .w(px(10.0))
        .h(px(10.0))
        .items_center()
        .justify_center()
        .accessible(true)
        .label(move || -> SharedString { tr(copy, summary::message(light.get())).into() })
        .child(style::status_light(light))
}

fn metadata(row: ReadSignal<Row>, copy: Copy) -> impl IntoElement {
    let branch = move || {
        row.with(|row| {
            row.summary.as_ref()?.git.as_ref().map(|git| {
                git.branch
                    .clone()
                    .unwrap_or_else(|| tr(copy, MessageId::NavigatorDetachedHead))
            })
        })
    };
    let worktree = move || {
        row.with(|row| {
            let git = row.summary.as_ref()?.git.as_ref()?;
            git.linked_worktree.then(|| {
                git.worktree
                    .file_name()
                    .unwrap_or(git.worktree.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            })
        })
    };
    let host = move || {
        row.with(|row| {
            let name = &row.summary.as_ref()?.daemon;
            (!name.is_empty()).then(|| name.clone())
        })
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(space::SM))
        .w_full()
        .min_w(px(0.0))
        .overflow_hidden()
        .tooltip(hint(move || {
            [branch(), worktree(), host()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
        }))
        .child(metadata_fact("git-branch", branch))
        .child(metadata_fact("worktree", worktree))
        .child(metadata_fact("server", host))
}

fn metadata_fact(
    icon: &'static str,
    value: impl Fn() -> Option<String> + std::marker::Copy + 'static,
) -> impl IntoElement {
    view()
        .flex_row()
        .min_w(px(0.0))
        .flex_1()
        .items_center()
        .gap(px(space::XS))
        .text_color(style::color(ColorRole::Muted))
        .style_when(move || value().is_none(), |s| s.hidden())
        .child(
            style::icon(icon)
                .size(px(dimension::COMPACT_ICON))
                .flex_none()
                .accessibility_elements_hidden(true),
        )
        .child(
            text(move || value().unwrap_or_default())
                .flex_1()
                .min_w(px(0.0))
                .modern_type(typography::WORKSPACE_METADATA)
                .font_weight(weight::REGULAR)
                .truncate(),
        )
}
