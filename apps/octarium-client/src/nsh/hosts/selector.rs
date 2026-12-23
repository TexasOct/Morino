//! Sidebar host filter pill, host menu projection, and connect/retry actions.

use std::rc::Rc;

use nsh_base::{MenuEvent, MenuItemElement};
use nsh_core::{overlay::Align, prelude::*};
use octarium_i18n::message::{MessageId, UiValue};
use octarium_ui_kit::{
    badge::{connection_dot, host_dot},
    button::{ButtonSize, ButtonTone, button},
    menu::{fit_menu_body, fit_menu_popup_style, menu_item, menu_separator},
    occlusion::menu,
    row::section_heading,
    style::{self, ColorRole, ModernStyled, dimension, shape, space, typography, weight},
};
use octarium_ui_surface::plugin::GuardKind;
use octarium_ui_workspace::hosts::{HostConnectionPhase, host_menu_entries};

use super::{editor::localize, manager::HostManager};
use crate::nsh::{app::Locale, shell::ShellState};

fn host_menu_row(
    icon: impl IntoElement,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    count: usize,
    selected: impl Fn() -> bool + 'static,
) -> MenuItemElement {
    let title = title.into();
    let subtitle = subtitle.into();
    let selected = Rc::new(selected);
    let checked_selected = selected.clone();
    style::picker_option()
        .role(Some(AccessibilityRole::MenuItemRadio))
        .checked(move || Some(checked_selected()))
        .accessibility_label(title.clone())
        .indicator(
            style::icon("check")
                .w(px(dimension::MENU_ICON))
                .h(px(dimension::MENU_ICON))
                .text_color(style::color(ColorRole::Accent))
                .opacity(move || if selected() { 1.0_f32 } else { 0.0_f32 }),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(dimension::PICKER_OPTION_GAP))
                .child(icon)
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(1.5))
                        .child(text(title).truncate())
                        .child(
                            text(subtitle)
                                .modern_type(typography::WORKSPACE_METADATA)
                                .font_weight(weight::REGULAR)
                                .text_color(style::color(ColorRole::Quiet))
                                .truncate(),
                        ),
                )
                .child(
                    text(count.to_string())
                        .modern_type(typography::WORKSPACE_METADATA)
                        .font_weight(weight::REGULAR)
                        .text_color(style::color(ColorRole::Quiet)),
                ),
        )
}

pub(in crate::nsh) fn host_menu_pill(
    state: ShellState,
    host_filter: Signal<Option<String>>,
    copy: Locale,
) -> impl IntoElement {
    let tr = move |id: MessageId| localize(copy, id);
    let tr_args = move |id: MessageId, args: &[(&'static str, UiValue)]| {
        copy.with(|i| i.borrow_mut().tr(id, args))
    };
    let model = state.link.model;
    let compact = state.compact;
    let guards = state.read(|s| s.guards().clone());
    let guard_snapshot = guards.snapshot();
    let blocked = computed(move || {
        guard_snapshot.get().is_active(GuardKind::ImeComposition)
            || guard_snapshot.get().is_active(GuardKind::ModalConfirm)
            || guard_snapshot.get().is_active(GuardKind::NavigationBlock)
    });
    let hostname = move || {
        let selected = host_filter.get();
        model.with(|m| {
            let fallback = tr(MessageId::CoreUnavailable);
            if let Some(sel) = selected {
                return host_menu_entries(m, &fallback)
                    .into_iter()
                    .find(|entry| entry.key == sel)
                    .map(|entry| entry.name)
                    .unwrap_or(fallback);
            }
            if m.daemons.len() > 1 {
                tr(MessageId::NavigatorHostAll)
            } else {
                m.server_hostname.clone().unwrap_or(fallback)
            }
        })
    };
    let manage = use_context::<HostManager>().expect("host manager");
    let open = signal(false);
    effect(move || {
        if blocked.get() && open.get() {
            open.set(false);
        }
    });
    let host_trigger = button(ButtonTone::Ghost, ButtonSize::Dense)
        .test_id("sidebar-host-trigger")
        .accessibility_label(move || Some(tr(MessageId::NavigatorHostMenuTitle).into()))
        .disabled(move || blocked.get())
        .disabled_style(|s| s.opacity(1.0))
        .flex_row()
        .items_center()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .h(px(dimension::TITLEBAR_ACTION))
        .px(px(5.0))
        .gap(px(3.0))
        .rounded(px(shape::TAB))
        .bg(AdaptiveColor::TRANSPARENT)
        .border(px(0.0))
        .hover(|s| {
            s.bg(style::wash_surface())
                .text_color(style::color(ColorRole::Text))
        })
        .active(|s| s.bg(style::line_border()))
        .style_when(
            move || compact.get(),
            |s| {
                s.h(px(dimension::MOBILE_TOUCH))
                    .px(px(space::SM))
                    .gap(px(space::SM))
            },
        )
        .child(when(
            move || compact.get(),
            move || {
                connection_dot(move || {
                    model.with(|m| m.connected || m.daemons.iter().any(|d| d.connected))
                })
            },
        ))
        .child(
            text(hostname)
                .modern_type(typography::PROJECT)
                .font_weight(weight::STRONG)
                .text_color(style::color(ColorRole::Link))
                .style_when(
                    move || compact.get(),
                    |s| {
                        s.text_size(px(typography::MOBILE_HOST.size))
                            .line_height(px(typography::MOBILE_HOST.line_height))
                            .font_weight(weight::BRAND)
                            .text_color(style::color(ColorRole::Text))
                    },
                )
                .truncate()
                .min_w(px(0.0)),
        )
        .child(
            style::icon("chevron-down")
                .flex_none()
                .w(px(13.0))
                .h(px(13.0))
                .text_color(style::color(ColorRole::Link))
                .style_when(
                    move || compact.get(),
                    |s| {
                        s.w(px(dimension::MOBILE_ICON_SM))
                            .h(px(dimension::MOBILE_ICON_SM))
                            .text_color(style::color(ColorRole::Muted))
                    },
                ),
        );
    let host_menu_height = signal(None::<f32>);
    let host_menu = menu()
        .open(move || Some(open.get()))
        .on_open_change(move |event: &MenuEvent| {
            if let MenuEvent::OpenChange(next, _) = event {
                open.set(*next && !blocked.get_untracked());
            }
        })
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(Points(space::XS))
        .margin(Points(dimension::COMPOSER_POPUP_VIEWPORT_INSET / 2.0))
        .popup_style(move |s| fit_menu_popup_style(s, host_menu_height, 244.0, 340.0))
        .trigger(host_trigger)
        .child(
            fit_menu_body(host_menu_height)
                .child(
                    section_heading(move || tr(MessageId::NavigatorHostMenuTitle))
                        .h(auto())
                        .px(px(8.0))
                        .pt(px(7.0))
                        .pb(px(5.0)),
                )
                .child(dynamic(move || {
                    let fallback = tr(MessageId::CoreUnavailable);
                    let (host_count, total_ws) = model.with(|m| {
                        let entries = host_menu_entries(m, &fallback);
                        let total: usize = entries.iter().map(|e| e.workspaces).sum();
                        (entries.len(), total)
                    });
                    let subtitle = tr_args(
                        MessageId::NavigatorHostAllSummary,
                        &[("count", UiValue::Text(host_count.to_string()))],
                    );
                    host_menu_row(
                        style::icon("server")
                            .w(px(dimension::MENU_ICON))
                            .h(px(dimension::MENU_ICON))
                            .text_color(style::color(ColorRole::Quiet)),
                        tr(MessageId::NavigatorHostAll),
                        subtitle,
                        total_ws,
                        move || host_filter.get().is_none(),
                    )
                    .on_select(move || host_filter.set(None))
                }))
                .child(each(
                    move || {
                        let fallback = tr(MessageId::CoreUnavailable);
                        model.with(|m| host_menu_entries(m, &fallback))
                    },
                    |entry| {
                        (
                            entry.idx,
                            entry.key.clone(),
                            entry.name.clone(),
                            entry.local,
                            entry.online,
                            entry.connecting,
                            entry.verified,
                            entry.observation_unavailable,
                            entry.activity_stale,
                            entry.workspaces,
                        )
                    },
                    move |item, _| {
                        let entry = item.get_untracked();
                        let idx = entry.idx;
                        let key = entry.key.clone();
                        let select_key = entry.key.clone();
                        let online = entry.online;
                        let role_text = tr(if entry.local {
                            MessageId::NavigatorHostLocal
                        } else {
                            MessageId::NavigatorHostRemote
                        });
                        let status_text = tr(super::details::phase_message(entry.phase));
                        let subtitle = if entry.phase == HostConnectionPhase::Connected
                            && entry.activity_stale
                        {
                            let stale = tr(MessageId::NavigatorHostActivityStale);
                            format!("{role_text} · {status_text} · {stale}")
                        } else {
                            format!("{role_text} · {status_text}")
                        };
                        let dot = host_dot(move || idx, move || online);
                        host_menu_row(
                            dot,
                            entry.name.clone(),
                            subtitle,
                            entry.workspaces,
                            move || host_filter.get().as_ref().is_some_and(|s| *s == key),
                        )
                        .on_select(move || {
                            let current = model.with_untracked(|m| {
                                host_menu_entries(m, "")
                                    .into_iter()
                                    .find(|host| host.key == select_key)
                            });
                            if let Some(current) = current {
                                host_filter.set(Some(current.key));
                            }
                        })
                    },
                ))
                .child(menu_separator())
                .child(dynamic(move || {
                    menu_item(Some("settings-2"), tr(MessageId::NavigatorHostManage), None)
                        .disabled(move || blocked.get())
                        .disabled_style(|s| s.opacity(1.0))
                        .on_select(move || {
                            if !blocked.get_untracked() {
                                manage.open();
                            }
                        })
                })),
        );
    view()
        .flex_row()
        .items_center()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .text_color(style::color(ColorRole::Link))
        .child(host_menu)
}
