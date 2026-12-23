//! Sidebar row presentation components and accessible row labels.

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    menu::tooltip,
    style::{
        self, ColorRole, ModernStyled, StatusLight, dimension, motion, space, typography, weight,
    },
};

use super::{
    model::{NavigatorTarget, Row, message},
    tr,
};
use crate::nsh::app::Locale;

pub(super) fn directory_empty(
    compact: bool,
    icon: &str,
    heading: String,
    hint_text: String,
) -> AnyElement {
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .px(px(if compact { space::LG } else { space::MD }))
        .child(
            view()
                .flex_col()
                .items_center()
                .gap(px(space::XS))
                .child(
                    style::icon(icon)
                        .size(px(dimension::EMPTY_STATE_ICON))
                        .text_color(style::color(ColorRole::Quiet)),
                )
                .child(
                    text(heading)
                        .modern_type(typography::WORKSPACE)
                        .font_weight(weight::MEDIUM)
                        .text_color(style::color(ColorRole::Muted))
                        .text_center(),
                )
                .child(when(
                    {
                        let empty_hint = !hint_text.is_empty();
                        move || empty_hint
                    },
                    move || {
                        text(hint_text.clone())
                            .modern_type(typography::SECONDARY)
                            .text_color(style::color(ColorRole::Quiet))
                            .text_center()
                    },
                )),
        )
        .into_element()
}

pub(super) fn section_heading(row: ReadSignal<Row>, copy: Locale) -> impl IntoElement {
    let status = move || row.with(Row::status);
    view()
        .flex_row()
        .items_center()
        .gap(px(dimension::SIDEBAR_ROW_GAP))
        .pt(px(space::MD))
        .pb(px(space::XS))
        .pl(px(dimension::SIDEBAR_ROW_INSET_X + dimension::SELECTED_MARK))
        .text_color(style::color(ColorRole::Muted))
        .child(dynamic(move || {
            let (icon, tone) = match status() {
                StatusLight::Error => ("triangle-alert", ColorRole::Danger),
                StatusLight::Running => ("circle-gauge", ColorRole::Accent),
                StatusLight::Done => ("circle-check-big", ColorRole::Success),
                StatusLight::Normal => ("circle-check", ColorRole::Muted),
            };
            view()
                .w(px(dimension::ICON))
                .items_center()
                .justify_center()
                .child(
                    style::icon(icon)
                        .w(px(dimension::DISCLOSURE_ICON))
                        .h(px(dimension::DISCLOSURE_ICON))
                        .text_color(style::color(tone)),
                )
        }))
        .child(text(move || tr(copy, message(status()))).modern_secondary())
}

pub(super) fn row_content(row: ReadSignal<Row>, project: bool, copy: Locale) -> impl IntoElement {
    view()
        .flex_col()
        .w_full()
        .min_w(px(0.0))
        .gap(px(space::XXS))
        .style_when(style::is_touch_layout, |s| {
            s.gap(px(space::MOBILE_ROW_TEXT_GAP))
        })
        .child(
            view()
                .flex_row()
                .w_full()
                .min_w(px(0.0))
                .items_center()
                .gap(px(7.0))
                .style_when(style::is_touch_layout, |s| s.gap(px(space::SM)))
                .child(if project {
                    style::adaptive_icon(
                        "chevron-right",
                        dimension::DISCLOSURE_ICON,
                        dimension::MOBILE_ICON_XS,
                    )
                    .flex_none()
                    .text_color(style::color(ColorRole::Muted))
                    .rotate(move || {
                        deg(if row.with(|row| row.expanded) {
                            90.0
                        } else {
                            0.0
                        })
                    })
                    .style_when(
                        || !reduce_motion(),
                        |s| s.transition().duration(motion::FEEDBACK_MS).ease_out(),
                    )
                    .accessibility_elements_hidden(true)
                    .into_element()
                } else {
                    view()
                        .flex_none()
                        .w(px(dimension::SIDEBAR_STATUS_SLOT))
                        .h(px(dimension::SIDEBAR_STATUS_SLOT))
                        .items_center()
                        .justify_center()
                        .child(when(
                            move || row.with(Row::status) != StatusLight::Normal,
                            move || status_light(row, copy),
                        ))
                        .into_element()
                })
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .tooltip(tooltip(move || row.with(|row| row.title.clone())))
                        .child(
                            text(move || row.with(|row| row.title.clone()))
                                .w_full()
                                .style_when(move || project, |s| s.font_weight(weight::EMPHASIS))
                                .truncate(),
                        ),
                ),
        )
        .child(when(move || !project, move || row_metadata(row, copy)))
}

fn status_light(row: ReadSignal<Row>, copy: Locale) -> impl IntoElement {
    let light = computed(move || row.with(Row::status));
    view()
        .flex_none()
        .w(px(dimension::SIDEBAR_STATUS_SLOT))
        .h(px(dimension::SIDEBAR_STATUS_SLOT))
        .items_center()
        .justify_center()
        .accessible(true)
        .label(move || -> SharedString { tr(copy, message(light.get())).into() })
        .child(style::status_light(light))
}

fn row_metadata(row: ReadSignal<Row>, copy: Locale) -> impl IntoElement {
    let project_name = move || row.with(|r| r.summary.as_ref()?.project.clone());
    let branch = move || {
        row.with(|row| {
            row.summary.as_ref()?.vcs.as_ref().map(|vcs| {
                vcs.branch
                    .clone()
                    .unwrap_or_else(|| tr(copy, MessageId::NavigatorDetachedHead))
            })
        })
    };
    let worktree = move || {
        row.with(|row| {
            let vcs = row.summary.as_ref()?.vcs.as_ref()?;
            vcs.linked_worktree.then(|| {
                vcs.worktree
                    .file_name()
                    .unwrap_or(vcs.worktree.as_os_str())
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
        .pl(px(dimension::SIDEBAR_STATUS_SLOT + 7.0))
        .style_when(style::is_touch_layout, |s| {
            s.gap(px(space::MOBILE_META_GAP))
                .pl(px(dimension::SIDEBAR_STATUS_SLOT + space::SM))
        })
        .w_full()
        .min_w(px(0.0))
        .overflow_hidden()
        .tooltip(tooltip(move || {
            [project_name(), branch(), worktree(), host()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
        }))
        .child(metadata_fact("folder", project_name))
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
        .flex_shrink(1.0)
        .items_center()
        .gap(px(space::XS))
        .style_when(style::is_touch_layout, |s| {
            s.gap(px(space::MOBILE_INLINE_GAP))
        })
        .text_color(style::color(ColorRole::Muted))
        .style_when(move || value().is_none(), |s| s.hidden())
        .child(
            style::adaptive_icon(icon, dimension::COMPACT_ICON, dimension::MOBILE_ICON_XS)
                .flex_none()
                .accessibility_elements_hidden(true),
        )
        .child(
            text(move || value().unwrap_or_default())
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .modern_type(typography::WORKSPACE_METADATA)
                .style_when(style::is_touch_layout, |s| {
                    s.modern_type(typography::MOBILE_META)
                })
                .font_weight(weight::REGULAR)
                .truncate(),
        )
}

pub(super) fn row_label(row: &Row, copy: Locale) -> String {
    match &row.target {
        NavigatorTarget::Project(_) => row.title.clone(),
        NavigatorTarget::Workspace(_, _) => {
            let status_text = tr(copy, message(row.status()));
            let Some(summary) = &row.summary else {
                return format!("{} · {status_text}", row.title);
            };
            let mut parts = vec![row.title.as_str(), status_text.as_str()];
            let branch = summary
                .vcs
                .as_ref()
                .and_then(|vcs| vcs.branch.as_deref())
                .unwrap_or_default();
            if !branch.is_empty() {
                parts.push(branch);
            }
            if !summary.daemon.is_empty() {
                parts.push(summary.daemon.as_str());
            }
            parts.join(" · ")
        }
    }
}
