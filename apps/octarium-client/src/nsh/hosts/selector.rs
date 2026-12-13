//! Sidebar host filter pill, host menu projection, and connect/disconnect actions.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::mpsc::{Receiver, TryRecvError},
};

use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiText, UiValue};
use octarium_ui_component::{
    badge::host_dot,
    button::{ButtonSize, ButtonTone, button, toolbar_icon_button, with_availability},
    menu::{fit_menu_body, fit_menu_popup_style, menu_item, menu_separator, tooltip},
    row::section_heading,
};
use octarium_ui_surface::plugin::GuardKind;
use octarium_ui_theme::{
    design::FeedbackLevel,
    occlusion::menu,
    style::{self, ColorRole, ModernStyled, dimension, space, typography, weight},
};
use octarium_ui_workspace::snapshot::{
    ATTACHED_DAEMON_ROW, DaemonRow, LOCAL_DAEMON_ROW, MemberFeedState, Snapshot, Status,
};

use super::{editor::localize, manager::HostManager};
use crate::{
    daemon::ProfileId,
    nsh::{app::Locale, shell::ShellState},
    runtime::DAEMON_DISCONNECTED,
};

#[derive(Clone, PartialEq, Eq)]
struct HostMenuEntry {
    idx: usize,
    key: String,
    name: String,
    local: bool,
    online: bool,
    connecting: bool,
    verified: bool,
    observation_unavailable: bool,
    activity_stale: bool,
    action: Option<HostAction>,
    workspaces: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum HostAction {
    Connect,
    Disconnect,
    Retry,
}

fn profile_action(row: &DaemonRow) -> Option<HostAction> {
    row.id.as_ref()?;
    if row.key == LOCAL_DAEMON_ROW || (row.primary && !row.connected) {
        return None;
    }
    if row.connected || row.connecting {
        Some(HostAction::Disconnect)
    } else if !row.connect_supported {
        None
    } else if row.reconnect.active
        || row.reconnect.exhausted
        || (row.error.is_some() && row.verified_backend.is_some())
    {
        Some(HostAction::Retry)
    } else {
        Some(HostAction::Connect)
    }
}

fn host_menu_entries(m: &Snapshot, fallback_name: &str) -> Vec<HostMenuEntry> {
    if m.daemons.is_empty() {
        return vec![HostMenuEntry {
            idx: 0,
            key: LOCAL_DAEMON_ROW.into(),
            name: m
                .server_hostname
                .clone()
                .unwrap_or_else(|| fallback_name.to_owned()),
            local: true,
            online: m.connected,
            connecting: false,
            verified: false,
            observation_unavailable: false,
            activity_stale: false,
            action: None,
            workspaces: m.workspaces.len(),
        }];
    }
    m.daemons
        .iter()
        .enumerate()
        .map(|(idx, d)| {
            let local = d.key == LOCAL_DAEMON_ROW;
            let workspaces = if d.primary && d.workspaces.is_empty() {
                m.workspaces.len()
            } else {
                d.workspaces.len()
            };
            HostMenuEntry {
                idx,
                key: d.key.clone(),
                name: d
                    .hostname
                    .clone()
                    .or_else(|| d.primary.then(|| m.server_hostname.clone()).flatten())
                    .unwrap_or_else(|| d.label.clone()),
                local,
                online: d.connected,
                connecting: d.connecting,
                verified: d.verified_backend.is_some(),
                observation_unavailable: d.connected
                    && m.status == Status::ObservationUnavailable
                    && m.selected.as_ref().is_some_and(|key| {
                        d.service
                            .as_ref()
                            .is_some_and(|service| service.backend == key.backend)
                    }),
                activity_stale: d.member_feed == MemberFeedState::Stale,
                action: profile_action(d),
                workspaces,
            }
        })
        .collect()
}

fn host_menu_row(
    icon: impl IntoElement,
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    count: usize,
    selected: impl Fn() -> bool + 'static,
) -> nsh_base::MenuItemElement {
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
    let connection = state.link.connection.clone();
    let reconnect_unavailable = connection.is_none();
    let reconnect = connection.clone();
    let notice = state.notice;
    let report_error = move |message: String| {
        notice.try_set(Some((UiText::verbatim(message), FeedbackLevel::Error)));
    };
    let replies = stored(RefCell::new(
        Vec::<(ProfileId, Receiver<Result<(), String>>)>::new(),
    ));
    if connection.is_some() {
        set_interval(std::time::Duration::from_millis(100), move || {
            replies.with(|replies| {
                replies
                    .borrow_mut()
                    .retain(|(_, reply)| match reply.try_recv() {
                        Ok(Ok(())) | Err(TryRecvError::Disconnected) => false,
                        Ok(Err(error)) => {
                            if error != DAEMON_DISCONNECTED {
                                report_error(error);
                            }
                            false
                        }
                        Err(TryRecvError::Empty) => true,
                    });
            });
        });
    }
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
    let host_trigger = button(ButtonTone::Glass, ButtonSize::Dense)
        .test_id("sidebar-host-trigger")
        .accessibility_label(move || Some(tr(MessageId::NavigatorHostMenuTitle).into()))
        .disabled(move || blocked.get())
        .flex_row()
        .items_center()
        .w_full()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .h(px(dimension::TITLEBAR_ACTION))
        .px(px(8.0))
        .gap(px(5.0))
        .style_when(
            move || compact.get(),
            |s| {
                s.h(px(dimension::MOBILE_TOUCH))
                    .px(px(space::MD))
                    .bg(style::surface_fill(style::SurfaceRole::Card))
                    .border_color(style::surface_edge(style::SurfaceRole::Card))
            },
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .flex_none()
                .child(dynamic(move || {
                    let selected = host_filter.get();
                    let fallback = tr(MessageId::CoreUnavailable);
                    let dots: Vec<(usize, bool)> = model.with(|m| {
                        let entries = host_menu_entries(m, &fallback);
                        if let Some(sel) = selected {
                            entries
                                .into_iter()
                                .find(|e| e.key == sel)
                                .map(|e| vec![(e.idx, e.online)])
                                .unwrap_or_else(|| vec![(0, m.connected)])
                        } else {
                            entries
                                .into_iter()
                                .take(3)
                                .map(|e| (e.idx, e.online))
                                .collect()
                        }
                    });
                    view().flex_row().items_center().gap(px(2.0)).children({
                        let show_identity = dots.len() > 1;
                        dots.into_iter().map(move |(idx, online)| {
                            let tone = if show_identity {
                                style::host_dot_color(idx)
                            } else if online {
                                style::color(ColorRole::Success).into()
                            } else {
                                style::color(ColorRole::Muted).into()
                            };
                            view()
                                .flex_none()
                                .w(px(6.5))
                                .h(px(6.5))
                                .rounded_full()
                                .border(px(1.25))
                                .border_color(tone)
                                .style_when(move || online, move |s| s.bg(tone))
                        })
                    })
                })),
        )
        .child(
            text(hostname)
                .modern_type(typography::PROJECT)
                .text_color(style::color(ColorRole::Body))
                .truncate()
                .flex_1()
                .min_w(px(0.0)),
        )
        .child(
            style::icon("chevron-down")
                .flex_none()
                .w(px(11.0))
                .h(px(11.0))
                .text_color(style::color(ColorRole::Quiet)),
        );
    let host_menu_height = signal(None::<f32>);
    let host_menu = menu()
        .open(move || Some(open.get()))
        .on_open_change(move |event: &nsh_base::MenuEvent| {
            if let nsh_base::MenuEvent::OpenChange(next, _) = event {
                open.set(*next && !blocked.get_untracked());
            }
        })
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
                            entry.action,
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
                        let status_text = tr(if entry.observation_unavailable {
                            MessageId::NavigatorHostObservationUnavailable
                        } else if online {
                            MessageId::NavigatorHostOnline
                        } else if entry.connecting {
                            MessageId::NavigatorHostConnecting
                        } else if entry.action.is_none()
                            && !entry.local
                            && entry.key != ATTACHED_DAEMON_ROW
                            && !entry.verified
                        {
                            MessageId::NavigatorHostUnsupported
                        } else if entry.verified {
                            MessageId::NavigatorHostVerified
                        } else if entry.action.is_some() {
                            MessageId::NavigatorHostSaved
                        } else {
                            MessageId::NavigatorHostOffline
                        });
                        let subtitle = if entry.activity_stale {
                            let stale = tr(MessageId::NavigatorHostActivityStale);
                            format!("{role_text} · {status_text} · {stale}")
                        } else {
                            format!("{role_text} · {status_text}")
                        };
                        let dot = host_dot(move || idx, move || online);
                        let filter = host_menu_row(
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
                        });
                        let mut group = view().flex_col().child(filter);
                        if let (Some(action), Some(connection)) = (entry.action, connection.clone())
                        {
                            let (icon, label) = match action {
                                HostAction::Connect => ("link", MessageId::NavigatorHostConnect),
                                HostAction::Disconnect => {
                                    ("close", MessageId::NavigatorHostDisconnect)
                                }
                                HostAction::Retry => ("refresh-cw", MessageId::NavigatorHostRetry),
                            };
                            let label = tr_args(label, &[("host", UiValue::Text(entry.name))]);
                            group = group.child(
                                menu_item(Some(icon), label, None)
                                    .disabled(move || blocked.get())
                                    .on_select(move || {
                                        if blocked.get() {
                                            return;
                                        }
                                        let id = model.with_untracked(|m| {
                                            let row = m
                                                .daemons
                                                .iter()
                                                .find(|row| row.key == entry.key)?;
                                            (profile_action(row) == Some(action))
                                                .then(|| row.id.clone())
                                                .flatten()
                                        });
                                        let Some(id) = id else { return };
                                        if action == HostAction::Disconnect {
                                            if let Err(error) = connection.disconnect_daemon(id) {
                                                report_error(error);
                                            }
                                            return;
                                        }
                                        replies.with(|replies| {
                                            let mut replies = replies.borrow_mut();
                                            if !replies.iter().any(|(pending, _)| pending == &id) {
                                                match connection.connect_daemon(id.clone()) {
                                                    Ok(reply) => replies.push((id, reply)),
                                                    Err(error) => report_error(error),
                                                }
                                            }
                                        });
                                    }),
                            );
                        }
                        group
                    },
                ))
                .child(menu_separator())
                .child(dynamic(move || {
                    menu_item(Some("settings-2"), tr(MessageId::NavigatorHostManage), None)
                        .disabled(move || blocked.get())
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
        .gap(px(4.0))
        .w_full()
        .px(px(space::SM))
        .pb(px(space::XS))
        .text_color(style::color(ColorRole::Muted))
        .child(view().flex_1().min_w(px(0.0)).child(host_menu))
        .child(
            view()
                .flex_none()
                .tooltip(tooltip(move || tr(MessageId::ShellReconnect)))
                .child(with_availability(
                    toolbar_icon_button("refresh-cw", dimension::TITLEBAR_ACTION)
                        .style_when(
                            move || compact.get(),
                            |s| s.size(px(dimension::MOBILE_TOUCH)),
                        )
                        .accessibility_label(move || Some(tr(MessageId::ShellReconnect).into()))
                        .disabled(move || reconnect_unavailable || blocked.get())
                        .on_press(move || {
                            if let Some(conn) = &reconnect {
                                let _ = conn.reconnect();
                            }
                        }),
                    computed(move || reconnect_unavailable),
                )),
        )
}
