//! Sidebar footer controls and Projects / Activity mode switcher.

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_component::{
    badge::count_badge,
    button::{ButtonSize, ButtonTone, button as ui_button, with_availability},
    control::segmented_track,
    menu::tooltip,
};
use octarium_ui_theme::style::{
    self, ModernStyled, SurfaceRole, dimension, shape, space, typography,
};

use super::{model::Mode, tr};
use crate::nsh::{app::Locale, projects::archive, shell::ShellState};

fn footer_action(icon: &str) -> nsh_base::ButtonElement {
    style::sidebar_footer_button(icon).w_full().flex_none()
}

pub(super) fn footer(state: ShellState, copy: Locale) -> impl IntoElement {
    let model = state.link.model;
    let compact = state.compact;
    let reconnect = state.link.connection.clone();
    let archive_state = state.clone();
    let archive_modal = use_context::<archive::ArchiveState>().expect("archive state");
    let settings = state.clone();
    let settings_active_state = state.clone();
    let settings_active = computed(move || {
        settings_active_state.read(|s| {
            s.main_page()
                .is_some_and(|k| k.resource.kind == octarium_ui_settings::surface::SETTINGS_KIND)
        })
    });
    let settings_blocked = state.clone();
    let scope = computed(move || {
        model.with(|m| {
            m.registry_service
                .clone()
                .filter(|s| m.matches_registry(m.request, s))
                .map(|s| (m.request, s))
        })
    });
    let archive_unavailable =
        computed(move || !model.with(|m| m.connected) || scope.get().is_none());
    let archive_disabled = computed(move || archive_state.blocked() || archive_unavailable.get());
    let open_archive = state.clone();
    let archive_button = view()
        .flex_1()
        .min_w(px(0.0))
        .tooltip(tooltip(move || {
            tr(copy, MessageId::NavigatorDaemonArchives)
        }))
        .child(
            with_availability(
                footer_action("inbox")
                    .style_when(
                        move || compact.get(),
                        |s| s.min_h(px(dimension::MOBILE_TOUCH)),
                    )
                    .disabled(move || archive_disabled.get()),
                archive_unavailable,
            )
            .selected(move || archive_modal.open.get())
            .accessibility_label(move || Some(tr(copy, MessageId::NavigatorDaemonArchives).into()))
            .on_press(move || {
                if archive_modal.open.get_untracked() {
                    archive_modal.close();
                } else {
                    archive_modal.open_modal(&open_archive);
                }
            })
            .child(text(move || tr(copy, MessageId::NavigatorDaemonArchives)).truncate())
            .child(when(
                move || {
                    model.with(|m| m.archive.scope == scope.get() && !m.archive.rows.is_empty())
                },
                move || count_badge(move || model.with(|m| m.archive.rows.len().to_string())),
            )),
        );
    let settings_button = view()
        .flex_1()
        .min_w(px(0.0))
        .tooltip(tooltip(move || tr(copy, MessageId::SettingsTitle)))
        .child(
            footer_action("settings-2")
                .style_when(
                    move || compact.get(),
                    |s| s.min_h(px(dimension::MOBILE_TOUCH)),
                )
                .disabled_style(|s| s.opacity(1.0))
                .selected(move || settings_active.get())
                .accessibility_label(move || Some(tr(copy, MessageId::SettingsTitle).into()))
                .disabled(move || settings_blocked.blocked())
                .on_press(move || settings.settings())
                .child(text(move || tr(copy, MessageId::SettingsTitle)).truncate()),
        );
    view()
        .flex_col()
        .flex_none()
        .border_t(px(dimension::BORDER))
        .border_color(style::surface_border())
        .child(
            view()
                .flex_col()
                .flex_none()
                .gap(px(dimension::SIDEBAR_FOOTER_INSET_Y))
                .px(px(dimension::SIDEBAR_FOOTER_INSET_X))
                .py(px(dimension::SIDEBAR_FOOTER_INSET_Y))
                .style_when(
                    move || compact.get(),
                    |s| s.px(px(space::LG)).py(px(space::SM)),
                )
                .child(when(
                    move || model.with(|m| !m.connected && m.error.is_some()),
                    move || {
                        let reconnect = reconnect.clone();
                        ui_button(ButtonTone::Ghost, ButtonSize::Medium)
                            .w_full()
                            .accessibility_label(move || {
                                Some(tr(copy, MessageId::ShellReconnect).into())
                            })
                            .on_press(move || {
                                if let Some(connection) = &reconnect {
                                    let _ = connection.reconnect();
                                }
                            })
                            .child(
                                text(move || tr(copy, MessageId::ShellReconnect))
                                    .modern_type(typography::SIDEBAR_FOOTER),
                            )
                    },
                ))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(space::SM))
                        .child(archive_button)
                        .child(settings_button),
                ),
        )
}

pub(super) fn view_switcher(
    mode: Signal<Mode>,
    compact: Memo<bool>,
    copy: Locale,
) -> impl IntoElement {
    const INSET: f32 = space::XXS + dimension::BORDER;
    let option = move |value, icon, label| {
        view().tooltip(tooltip(move || tr(copy, label))).child(
            style::ghost_icon(icon)
                .w(px(dimension::DIALOG_CLOSE))
                .h(px(dimension::TITLEBAR_ACTION - 2.0 * INSET))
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
    segmented_track()
        .test_id("sidebar-view-switcher")
        .flex_none()
        .h(px(dimension::TITLEBAR_ACTION))
        .style_when(
            move || compact.get(),
            |s| {
                s.h(px(dimension::MOBILE_TOUCH + 2.0 * INSET))
                    .bg(style::surface_fill(SurfaceRole::Card))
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
