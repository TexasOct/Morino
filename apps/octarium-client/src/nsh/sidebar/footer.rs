//! Sidebar footer controls and Projects / Activity mode switcher.

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::style::{
    self, ColorRole, ModernStyled, SurfaceRole, dimension, shape, space, typography,
};
use octarium_ui_kit::{
    button::{ButtonSize, ButtonTone, button as ui_button, with_availability},
    control::segmented_track,
    menu::tooltip,
};

use super::{model::Mode, tr};
use crate::nsh::{app::Locale, projects::archive, shell::ShellState};

fn footer_action(icon: &str) -> nsh_base::ButtonElement {
    style::sidebar_footer_button(icon).flex_none()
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
    let theme = use_context::<crate::nsh::preferences::ShellTheme>().expect("shell preferences");
    let theme_blocked = state.clone();
    let theme_press = state.clone();
    let archive_unavailable = computed(move || model.with(|m| m.archive_scope().is_none()));
    let archive_disabled = computed(move || archive_state.blocked() || archive_unavailable.get());
    let open_archive = state.clone();
    let archive_button = view()
        .test_id("sidebar-footer-archive")
        .flex_none()
        .tooltip(tooltip(move || {
            tr(copy, MessageId::NavigatorDaemonArchives)
        }))
        .child(
            with_availability(
                footer_action("inbox")
                    .style_when(
                        move || compact.get(),
                        |s| {
                            s.w(|| px(style::mobile_touch_target()))
                                .h(|| px(style::mobile_touch_target()))
                        },
                    )
                    .disabled(move || archive_disabled.get()),
                archive_unavailable,
            )
            .selected(move || archive_modal.open.get())
            .selected_style(|s| {
                s.bg(style::color(ColorRole::SelectedRow))
                    .text_color(style::color(ColorRole::Text))
            })
            .accessibility_label(move || Some(tr(copy, MessageId::NavigatorDaemonArchives).into()))
            .on_press(move || {
                if archive_modal.open.get_untracked() {
                    archive_modal.close();
                } else {
                    archive_modal.open_modal(&open_archive);
                }
            }),
        );
    let settings_button = view()
        .test_id("sidebar-footer-settings")
        .flex_none()
        .tooltip(tooltip(move || tr(copy, MessageId::SettingsTitle)))
        .child(
            footer_action("settings")
                .style_when(
                    move || compact.get(),
                    |s| {
                        s.w(|| px(style::mobile_touch_target()))
                            .h(|| px(style::mobile_touch_target()))
                    },
                )
                .disabled_style(|s| s.opacity(1.0))
                .selected(move || settings_active.get())
                .selected_style(|s| {
                    s.bg(style::color(ColorRole::SelectedRow))
                        .text_color(style::color(ColorRole::Text))
                })
                .accessibility_label(move || Some(tr(copy, MessageId::SettingsTitle).into()))
                .disabled(move || settings_blocked.blocked())
                .on_press(move || settings.settings()),
        );
    let theme_button = view()
        .test_id("sidebar-footer-theme")
        .flex_none()
        .tooltip(tooltip(move || tr(copy, MessageId::SettingsTheme)))
        .child(
            footer_action("sun")
                .style_when(
                    move || compact.get(),
                    |s| {
                        s.w(|| px(style::mobile_touch_target()))
                            .h(|| px(style::mobile_touch_target()))
                    },
                )
                .disabled_style(|s| s.opacity(1.0))
                .selected(move || theme.dark.get())
                .selected_style(|s| {
                    s.bg(style::color(ColorRole::SelectedRow))
                        .text_color(style::color(ColorRole::Text))
                })
                .accessibility_label(move || Some(tr(copy, MessageId::SettingsTheme).into()))
                .disabled(move || theme_blocked.blocked())
                .on_press(move || {
                    if !theme_press.blocked() {
                        (theme.toggle)();
                    }
                }),
        );
    view().flex_col().flex_none().child(style::divider()).child(
        view()
            .flex_col()
            .flex_none()
            .gap(px(dimension::SIDEBAR_FOOTER_INSET_Y))
            .px(px(dimension::SIDEBAR_FOOTER_INSET_X))
            .py(px(dimension::SIDEBAR_FOOTER_INSET_Y))
            .style_when(
                move || compact.get(),
                |s| {
                    s.px(px(space::MOBILE_PAGE_X))
                        .pt(px(space::MOBILE_SECTION_GAP))
                        .pb(move || {
                            px(space::MOBILE_SECTION_GAP
                                + if keyboard_height().0 > 0.0 {
                                    0.0
                                } else {
                                    safe_area().bottom.0
                                })
                        })
                },
            )
            .child(when(
                move || model.with(|m| !m.connected && m.error.is_some() && !m.reconnect.active),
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
                    .test_id("sidebar-footer-actions")
                    .flex_row()
                    .items_center()
                    .justify_start()
                    .gap(px(space::XS))
                    .style_when(
                        move || compact.get(),
                        |s| s.gap(px(space::MOBILE_TOOLBAR_GAP)),
                    )
                    .child(settings_button)
                    .child(archive_button)
                    .child(theme_button),
            ),
    )
}

pub(super) fn view_switcher(
    mode: Signal<Mode>,
    compact: Memo<bool>,
    copy: Locale,
) -> impl IntoElement {
    let option = move |value, icon, label| {
        view().tooltip(tooltip(move || tr(copy, label))).child(
            ui_button(ButtonTone::Ghost, ButtonSize::Default)
                .px(px(0.0))
                .border(px(0.0))
                .w(px(dimension::DIALOG_CLOSE))
                .h(px(
                    dimension::TITLEBAR_ACTION - 2.0 * dimension::SEGMENTED_TRACK_INSET
                ))
                .style_when(
                    move || compact.get(),
                    |s| {
                        s.w(px(dimension::MOBILE_DIALOG_ACTION))
                            .h(px(dimension::MOBILE_DIALOG_ACTION
                                - 2.0 * dimension::SEGMENTED_TRACK_INSET))
                    },
                )
                .adaptive_rounded(shape::CONTROL, shape::MOBILE_SEGMENTED)
                .selected(move || mode.get() == value)
                .selected_style(|s| {
                    s.bg(style::color(ColorRole::SelectedRow))
                        .text_color(style::color(ColorRole::Text))
                })
                .style_when(
                    move || mode.get() == value,
                    |s| s.shadow(style::selected_row_shadows()),
                )
                .style_when(
                    move || mode.get() == value && dark(),
                    |s| s.shadow(style::selected_row_shadows_for(true)),
                )
                .accessibility_label(move || Some(tr(copy, label).into()))
                .on_press(move || mode.set(value))
                .child(
                    style::adaptive_icon(icon, dimension::ICON, dimension::MOBILE_ICON_MD)
                        .accessibility_elements_hidden(true),
                ),
        )
    };
    segmented_track()
        .test_id("sidebar-view-switcher")
        .flex_none()
        .h(px(dimension::TITLEBAR_ACTION))
        .style_when(
            move || compact.get(),
            |s| {
                s.h(px(dimension::MOBILE_DIALOG_ACTION))
                    .bg(style::surface_fill(SurfaceRole::Card))
            },
        )
        .gap(px(space::XXS))
        .p(px(dimension::SEGMENTED_TRACK_INSET))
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
