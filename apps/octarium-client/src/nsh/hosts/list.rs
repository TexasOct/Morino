//! Host manager list views: compact desktop left rail and mobile push-stack host list.

use nsh_base::MenuEvent;
use nsh_core::{overlay::Align, prelude::*};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    badge::{connection_dot, host_dot},
    button::{ButtonTone, with_availability},
    menu::{fit_menu_body, fit_menu_popup_style, menu_separator, reactive_menu_item},
    occlusion::menu,
    style::{self, ColorRole, ModernStyled, dimension, shape, space, typography, weight},
};
use octarium_ui_surface::frame::dialog::{self, Action};

use super::{
    details::{HostTarget, status},
    editor::{action, localize},
    manager::{HostManager, Page, PairReturn},
    style as host_style,
};
use crate::{
    daemon::{ProfileCatalog, ProfileEndpoint, ProfileRecord},
    nsh::{app::Locale, shell::ShellState},
};

fn is_warning_status(id: MessageId) -> bool {
    matches!(
        id,
        MessageId::NavigatorHostConnecting
            | MessageId::NavigatorHostReconnecting
            | MessageId::NavigatorHostObservationUnavailable
    )
}

fn rail_row_button(selected: impl Fn() -> bool + Copy + 'static) -> nsh_base::ButtonElement {
    nsh_base::button()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap(px(space::SM))
        .px(px(space::SM))
        .py(px(space::XS + 2.0))
        .rounded(px(shape::CONTROL))
        .bg(move || -> AdaptiveColor {
            if selected() {
                style::color(ColorRole::SelectedRow).into()
            } else {
                AdaptiveColor::TRANSPARENT
            }
        })
        .shadow(style::selected_row_shadows())
        .style_when(move || !selected(), |s| s.shadow(Vec::new()))
        .style_when(
            move || selected() && dark(),
            |s| s.shadow(style::selected_row_shadows_for(true)),
        )
        .hover(move |s| {
            if selected() {
                s
            } else {
                s.bg(style::wash_surface())
            }
        })
        .active(|s| s.bg(style::line_border()))
        .focus_visible(|s| {
            s.bg(style::focus_surface())
                .text_color(style::color(ColorRole::Text))
        })
}

struct RowMenuItem {
    record: ProfileRecord,
    target: HostTarget,
    online: Memo<bool>,
    can_pair: Memo<bool>,
}

fn remote_row_menu(
    state: &ShellState,
    manager: HostManager,
    copy: Locale,
    item: RowMenuItem,
    blocked: impl Fn() -> bool + Copy + 'static,
    trigger_size: f32,
) -> impl IntoElement {
    let RowMenuItem {
        record,
        target,
        online,
        can_pair,
    } = item;
    let open = signal(false);
    let menu_height = signal(None::<f32>);
    let pair_state = state.clone();
    let edit_record = record.clone();
    let remove_record = record.clone();
    let host_label = record.configuration.label.clone();
    let busy = computed(move || manager.busy.get());
    menu()
        .open(move || Some(open.get()))
        .on_open_change(move |event: &MenuEvent| {
            if let MenuEvent::OpenChange(next, _) = event {
                open.set(*next && !blocked());
            }
        })
        .placement(Placement::Bottom)
        .align(Align::End)
        .offset(Points(space::XS))
        .popup_style(move |s| fit_menu_popup_style(s, menu_height, 156.0, 220.0))
        .trigger(
            host_style::overflow_menu_trigger(
                trigger_size,
                ButtonTone::Ghost,
                move || host_label.clone(),
                blocked,
                busy,
            )
            .test_id("host-profile-menu"),
        )
        .child(
            fit_menu_body(menu_height)
                .child(when(
                    move || online.get() && can_pair.get(),
                    {
                        let pair_state = pair_state.clone();
                        let target = target.clone();
                        move || {
                            let pair_state = pair_state.clone();
                            let target = target.clone();
                            reactive_menu_item(Some("link"), move || {
                                localize(copy, MessageId::NavigatorPairNewDevice)
                            })
                            .on_select(move || {
                                open.set(false);
                                manager.host_pairing.begin(&pair_state, target.clone());
                                manager.show(Page::PairHost {
                                    target: target.clone(),
                                    return_to: PairReturn::List,
                                });
                            })
                        }
                    },
                ))
                .child(
                    reactive_menu_item(Some("pencil"), move || {
                        localize(copy, MessageId::NavigatorHostEdit)
                    })
                    .on_select(move || {
                        open.set(false);
                        manager.show(Page::Edit(edit_record.clone()));
                    }),
                )
                .child(menu_separator())
                .child(
                    reactive_menu_item(Some("trash"), move || {
                        localize(copy, MessageId::NavigatorHostDelete)
                    })
                    .on_select(move || {
                        open.set(false);
                        manager.show(Page::Remove(remove_record.clone()));
                    }),
                ),
        )
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn local_rail_row(
    state: &ShellState,
    manager: HostManager,
    copy: Locale,
    blocked: impl Fn() -> bool + Copy + 'static,
) -> View {
    let model = state.link.model;
    let online = computed(move || {
        model.with(|m| {
            HostTarget::Local
                .row(&m.daemons)
                .is_some_and(|r| r.connected)
        })
    });
    let selected = move || manager.selected.get() == HostTarget::Local;
    let busy = computed(move || manager.busy.get());
    view()
        .test_id("host-manager-local")
        .flex_row()
        .items_center()
        .w_full()
        .child(with_availability(
            rail_row_button(selected)
                .test_id("host-local-details")
                .accessibility_label(move || {
                    Some(
                        model
                            .with(|m| {
                                HostTarget::Local
                                    .row(&m.daemons)
                                    .and_then(|r| r.hostname.clone())
                                    .unwrap_or_else(|| localize(copy, MessageId::NavigatorHostLocal))
                            })
                            .into(),
                    )
                })
                .disabled(blocked)
                .on_press(move || manager.inspect(HostTarget::Local))
                .child(host_dot(|| 0, move || online.get()))
                .child(
                    view()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(1.0))
                        .child(
                            text(move || {
                                model.with(|m| {
                                    HostTarget::Local
                                        .row(&m.daemons)
                                        .and_then(|r| r.hostname.clone())
                                        .unwrap_or_else(|| {
                                            localize(copy, MessageId::NavigatorHostLocal)
                                        })
                                })
                            })
                            .modern_type(typography::PROJECT)
                            .font_weight(weight::EMPHASIS)
                            .text_color(style::color(ColorRole::Text))
                            .truncate(),
                        )
                        .child(
                            text(move || {
                                let st = model.with(|m| status(HostTarget::Local.row(&m.daemons)));
                                let local = localize(copy, MessageId::NavigatorHostLocal);
                                if st == MessageId::NavigatorHostOnline {
                                    local
                                } else {
                                    format!("{local} · {}", localize(copy, st))
                                }
                            })
                            .modern_type(typography::SECONDARY)
                            .text_color(style::color(ColorRole::Quiet))
                            .truncate(),
                        ),
                ),
            busy,
        ))
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn attached_rail_row(
    state: &ShellState,
    manager: HostManager,
    copy: Locale,
    blocked: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let model = state.link.model;
    let has_attached =
        computed(move || model.with(|m| HostTarget::Attached.row(&m.daemons).is_some()));
    let online = computed(move || {
        model.with(|m| {
            HostTarget::Attached
                .row(&m.daemons)
                .is_some_and(|r| r.connected)
        })
    });
    when(
        move || has_attached.get(),
        move || {
            let selected = move || manager.selected.get() == HostTarget::Attached;
            let busy = computed(move || manager.busy.get());
            with_availability(
                rail_row_button(selected)
                    .accessibility_label(move || {
                        Some(localize(copy, MessageId::NavigatorHostAttached).into())
                    })
                    .disabled(blocked)
                    .on_press(move || manager.inspect(HostTarget::Attached))
                    .child(host_dot(|| 1, move || online.get()))
                    .child(
                        view()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap(px(1.0))
                            .child(
                                text(move || {
                                    model.with(|m| {
                                        HostTarget::Attached
                                            .row(&m.daemons)
                                            .and_then(|r| r.hostname.clone())
                                            .unwrap_or_else(|| {
                                                localize(copy, MessageId::NavigatorHostAttached)
                                            })
                                    })
                                })
                                .modern_type(typography::PROJECT)
                                .font_weight(weight::EMPHASIS)
                                .text_color(style::color(ColorRole::Text))
                                .truncate(),
                            )
                            .child(
                                text(move || {
                                    let st =
                                        model.with(|m| status(HostTarget::Attached.row(&m.daemons)));
                                    localize(copy, st)
                                })
                                .modern_type(typography::SECONDARY)
                                .text_color(style::color(ColorRole::Quiet))
                                .truncate(),
                            ),
                    ),
                busy,
            )
        },
    )
}

/// Compact desktop Master–Detail left rail showing local/attached hosts and saved remotes.
pub(super) fn rail(
    state: &ShellState,
    catalog: Option<&ProfileCatalog>,
    manager: HostManager,
    copy: Locale,
    blocked: impl Fn() -> bool + Copy + 'static,
) -> View {
    let model = state.link.model;
    let mut body = view()
        .flex_col()
        .w_full()
        .gap(px(space::MD - 2.0))
        .px(px(space::SM))
        .py(px(space::XS));

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        body = body.child(
            view()
                .flex_col()
                .gap(px(space::XXS))
                .child(host_style::section_head(
                    move || localize(copy, MessageId::NavigatorHostLocal),
                    None,
                ))
                .child(local_rail_row(state, manager, copy, blocked))
                .child(attached_rail_row(state, manager, copy, blocked)),
        );
    }

    let remote_count = catalog.map(|c| c.profiles.len());
    let mut remote_section = view().flex_col().gap(px(space::XXS)).child(
        host_style::section_head(
            move || localize(copy, MessageId::NavigatorHostRemote),
            remote_count.map(|n| computed(move || Some(n))),
        ),
    );
    if let Some(catalog) = catalog {
        if catalog.profiles.is_empty() {
            remote_section = remote_section.child(
                text(move || localize(copy, MessageId::NavigatorHostProfilesEmpty))
                    .modern_type(typography::SECONDARY)
                    .text_color(style::color(ColorRole::Quiet))
                    .px(px(space::SM))
                    .py(px(space::SM)),
            );
        } else {
            for (idx, record) in catalog.profiles.iter().enumerate() {
                let target = HostTarget::Remote(record.id.clone());
                let sel_target = target.clone();
                let press_target = target.clone();
                let profile = record.id.clone();
                let pair_profile = record.id.clone();
                let display_profile = record.id.clone();
                let sub_profile = record.id.clone();
                let status_profile = record.id.clone();
                let label = record.configuration.label.clone();
                let aria_label = label.clone();
                let endpoint_hint = endpoint_hint(record);
                let online = computed(move || {
                    model.with(|m| {
                        m.daemons
                            .iter()
                            .any(|row| row.id.as_ref() == Some(&profile) && row.connected)
                    })
                });
                let can_pair = computed(move || {
                    model.with(|m| {
                        m.daemons.iter().any(|row| {
                            row.id.as_ref() == Some(&pair_profile)
                                && row.connected
                                && row.endpoint.supports_host_pairing()
                        })
                    })
                });
                let row_status = computed(move || {
                    model.with(|m| {
                        status(
                            m.daemons
                                .iter()
                                .find(|row| row.id.as_ref() == Some(&status_profile)),
                        )
                    })
                });
                let selected_memo = computed(move || manager.selected.get() == sel_target);
                let selected = move || selected_memo.get();
                let busy = computed(move || manager.busy.get());
                let hovered = signal(false);
                let row = view()
                    .relative()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                    .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
                    .child(with_availability(
                        rail_row_button(selected)
                            .test_id("host-profile-details")
                            .pr(px(space::XS
                                + 2.0
                                + host_style::RAIL_MENU_TRIGGER_SIZE
                                + space::XS))
                            .style_when(
                                move || !selected() && hovered.get(),
                                |s| s.bg(style::wash_surface()),
                            )
                            .accessibility_label(move || Some(aria_label.clone().into()))
                            .disabled(blocked)
                            .on_press(move || manager.inspect(press_target.clone()))
                            .child(host_dot(move || idx + 1, move || online.get()))
                            .child(
                                view()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .gap(px(1.0))
                                    .child(
                                        text(move || {
                                            model.with(|m| {
                                                m.daemons
                                                    .iter()
                                                    .find(|row| {
                                                        row.id.as_ref() == Some(&display_profile)
                                                    })
                                                    .and_then(|row| row.hostname.clone())
                                                    .filter(|s| !s.trim().is_empty())
                                                    .unwrap_or_else(|| label.clone())
                                            })
                                        })
                                        .modern_type(typography::PROJECT)
                                        .font_weight(weight::EMPHASIS)
                                        .text_color(style::color(ColorRole::Text))
                                        .truncate(),
                                    )
                                    .child(
                                        text(move || {
                                            let st = row_status.get();
                                            if st != MessageId::NavigatorHostOnline {
                                                return localize(copy, st);
                                            }
                                            model
                                                .with(|m| {
                                                    m.daemons
                                                        .iter()
                                                        .find(|row| {
                                                            row.id.as_ref() == Some(&sub_profile)
                                                        })
                                                        .and_then(|row| {
                                                            row.endpoint
                                                                .remote_address()
                                                                .map(|(h, p)| format!("{h}:{p}"))
                                                        })
                                                })
                                                .or_else(|| endpoint_hint.clone())
                                                .unwrap_or_else(|| localize(copy, st))
                                        })
                                        .modern_type(typography::SECONDARY)
                                        .font_family(typography::KEYBOARD_FAMILY)
                                        .text_color(move || {
                                            let st = row_status.get();
                                            style::color(if is_warning_status(st) {
                                                ColorRole::Warning
                                            } else {
                                                ColorRole::Quiet
                                            })
                                        })
                                        .truncate(),
                                    ),
                            ),
                        busy,
                    ))
                    .child(
                        view()
                            .absolute()
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .right(px(space::XS + 2.0))
                            .items_center()
                            .justify_center()
                            .child(remote_row_menu(
                                state,
                                manager,
                                copy,
                                RowMenuItem {
                                    record: record.clone(),
                                    target,
                                    online,
                                    can_pair,
                                },
                                blocked,
                                host_style::RAIL_MENU_TRIGGER_SIZE,
                            )),
                    );
                remote_section = remote_section.child(row);
            }
        }
    } else {
        let reload_state = state.clone();
        remote_section = remote_section.child(
            view().px(px(space::XS)).py(px(space::XS)).child(action(
                copy,
                MessageId::NavigatorHostProfilesReload,
                blocked,
                move || manager.busy.get(),
                move || manager.reload(&reload_state),
            )),
        );
    }
    body.child(remote_section)
}

/// Mobile push-stack host list (grouped cards, >=44pt touch rows).
pub(super) fn mobile_list(
    body: View,
    catalog: Option<&ProfileCatalog>,
    manager: HostManager,
    copy: Locale,
    blocked: impl Fn() -> bool + Copy + 'static,
    state: &ShellState,
) -> View {
    let model = state.link.model;
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let body = {
        let local_online = computed(move || {
            model.with(|m| {
                HostTarget::Local
                    .row(&m.daemons)
                    .is_some_and(|r| r.connected)
            })
        });
        let busy = computed(move || manager.busy.get());
        body.child(
            view()
                .flex_col()
                .gap(px(space::SM))
                .child(host_style::section_head(
                    move || localize(copy, MessageId::NavigatorHostLocal),
                    None,
                ))
                .child(
                    host_style::group_surface().test_id("host-manager-local").child(
                        with_availability(
                            nsh_base::button()
                                .test_id("host-local-details")
                                .flex_row()
                                .items_center()
                                .w_full()
                                .min_h(px(dimension::MOBILE_ROW_TALL_HEIGHT))
                                .px(px(space::MOBILE_ROW_INSET_X))
                                .py(px(space::MOBILE_ROW_INSET_Y))
                                .gap(px(space::SM))
                                .adaptive_rounded(shape::CONTROL, shape::MOBILE_ROW)
                                .hover(|s| s.bg(style::wash_surface()))
                                .active(|s| s.bg(style::line_border()))
                                .accessibility_label(move || {
                                    Some(localize(copy, MessageId::NavigatorHostLocal).into())
                                })
                                .disabled(blocked)
                                .on_press(move || manager.inspect(HostTarget::Local))
                                .child(host_dot(|| 0, move || local_online.get()))
                                .child(
                                    view()
                                        .flex_col()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .gap(px(space::MOBILE_ROW_TEXT_GAP))
                                        .child(
                                            text(move || {
                                                model.with(|m| {
                                                    HostTarget::Local
                                                        .row(&m.daemons)
                                                        .and_then(|r| r.hostname.clone())
                                                        .unwrap_or_else(|| {
                                                            localize(
                                                                copy,
                                                                MessageId::NavigatorHostLocal,
                                                            )
                                                        })
                                                })
                                            })
                                            .modern_type(typography::MOBILE_UI)
                                            .font_weight(weight::EMPHASIS)
                                            .text_color(style::color(ColorRole::Text))
                                            .truncate(),
                                        )
                                        .child(
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .gap(px(dimension::DETAIL_GAP))
                                                .child(connection_dot(move || local_online.get()))
                                                .child(
                                                    text(move || {
                                                        let st = model.with(|m| {
                                                            status(
                                                                HostTarget::Local.row(&m.daemons),
                                                            )
                                                        });
                                                        localize(copy, st)
                                                    })
                                                    .modern_type(typography::MOBILE_META)
                                                    .text_color(style::color(ColorRole::Muted)),
                                                ),
                                        ),
                                )
                                .child(
                                    style::adaptive_icon(
                                        "chevron-right",
                                        dimension::COMPACT_ICON,
                                        dimension::MOBILE_ICON_XS,
                                    )
                                    .text_color(style::color(ColorRole::Quiet))
                                    .accessibility_elements_hidden(true),
                                ),
                            busy,
                        ),
                    ),
                ),
        )
    };

    let mut body = body;
    if let Some(catalog) = catalog {
        let count = catalog.profiles.len();
        let mut section = view().flex_col().gap(px(space::SM)).child(
            host_style::section_head(
                move || localize(copy, MessageId::NavigatorHostRemote),
                Some(computed(move || Some(count))),
            ),
        );
        if catalog.profiles.is_empty() {
            section = section.child(dialog::notice(
                "server",
                move || localize(copy, MessageId::NavigatorHostProfilesEmpty),
                ColorRole::Muted,
            ));
        } else {
            let mut list = host_style::group_surface();
            for (idx, record) in catalog.profiles.iter().enumerate() {
                let target = HostTarget::Remote(record.id.clone());
                let press_target = target.clone();
                let profile = record.id.clone();
                let pair_profile = record.id.clone();
                let display_profile = record.id.clone();
                let sub_profile = record.id.clone();
                let status_profile = record.id.clone();
                let label = record.configuration.label.clone();
                let aria_label = label.clone();
                let endpoint_hint = endpoint_hint(record);
                let online = computed(move || {
                    model.with(|m| {
                        m.daemons
                            .iter()
                            .any(|row| row.id.as_ref() == Some(&profile) && row.connected)
                    })
                });
                let can_pair = computed(move || {
                    model.with(|m| {
                        m.daemons.iter().any(|row| {
                            row.id.as_ref() == Some(&pair_profile)
                                && row.connected
                                && row.endpoint.supports_host_pairing()
                        })
                    })
                });
                let busy = computed(move || manager.busy.get());
                let hovered = signal(false);
                list = list.child(
                    view()
                        .relative()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .on_mouse_enter(move |_: &MouseEvent| hovered.set(true))
                        .on_mouse_leave(move |_: &MouseEvent| hovered.set(false))
                        .child(with_availability(
                            nsh_base::button()
                                .test_id("host-profile-details")
                                .flex_row()
                                .flex_1()
                                .w_full()
                                .min_w(px(0.0))
                                .items_center()
                                .min_h(px(dimension::MOBILE_ROW_TALL_HEIGHT))
                                .pl(px(space::MOBILE_ROW_INSET_X))
                                .pr(px(space::XS + host_style::MOBILE_ACTION_HEIGHT + space::SM))
                                .py(px(space::MOBILE_ROW_INSET_Y))
                                .gap(px(space::SM))
                                .adaptive_rounded(shape::CONTROL, shape::MOBILE_ROW)
                                .style_when(
                                    move || hovered.get(),
                                    |s| s.bg(style::wash_surface()),
                                )
                                .hover(|s| s.bg(style::wash_surface()))
                                .active(|s| s.bg(style::line_border()))
                                .accessibility_label(move || Some(aria_label.clone().into()))
                                .disabled(blocked)
                                .on_press(move || manager.inspect(press_target.clone()))
                                .child(host_dot(move || idx + 1, move || online.get()))
                                .child(
                                    view()
                                        .flex_col()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .gap(px(space::MOBILE_ROW_TEXT_GAP))
                                        .child(
                                            text(move || {
                                                model.with(|m| {
                                                    m.daemons
                                                        .iter()
                                                        .find(|row| {
                                                            row.id.as_ref()
                                                                == Some(&display_profile)
                                                        })
                                                        .and_then(|row| row.hostname.clone())
                                                        .filter(|s| !s.trim().is_empty())
                                                        .unwrap_or_else(|| label.clone())
                                                })
                                            })
                                            .modern_type(typography::MOBILE_UI)
                                            .font_weight(weight::EMPHASIS)
                                            .text_color(style::color(ColorRole::Text))
                                            .truncate(),
                                        )
                                        .child(
                                            text(move || {
                                                let st = model.with(|m| {
                                                    status(m.daemons.iter().find(|row| {
                                                        row.id.as_ref() == Some(&status_profile)
                                                    }))
                                                });
                                                let addr = model
                                                    .with(|m| {
                                                        m.daemons
                                                            .iter()
                                                            .find(|row| {
                                                                row.id.as_ref()
                                                                    == Some(&sub_profile)
                                                            })
                                                            .and_then(|row| {
                                                                row.endpoint
                                                                    .remote_address()
                                                                    .map(|(h, p)| {
                                                                        format!("{h}:{p}")
                                                                    })
                                                            })
                                                    })
                                                    .or_else(|| endpoint_hint.clone());
                                                match addr {
                                                    Some(a) => {
                                                        format!("{a} · {}", localize(copy, st))
                                                    }
                                                    None => localize(copy, st),
                                                }
                                            })
                                            .modern_type(typography::MOBILE_META)
                                            .text_color(style::color(ColorRole::Muted))
                                            .truncate(),
                                        ),
                                )
                                .child(
                                    style::adaptive_icon(
                                        "chevron-right",
                                        dimension::COMPACT_ICON,
                                        dimension::MOBILE_ICON_XS,
                                    )
                                    .text_color(style::color(ColorRole::Quiet))
                                    .accessibility_elements_hidden(true),
                                ),
                            busy,
                        ))
                        .child(
                            view()
                                .absolute()
                                .top(px(0.0))
                                .bottom(px(0.0))
                                .right(px(space::XS))
                                .items_center()
                                .justify_center()
                                .child(remote_row_menu(
                                    state,
                                    manager,
                                    copy,
                                    RowMenuItem {
                                        record: record.clone(),
                                        target,
                                        online,
                                        can_pair,
                                    },
                                    blocked,
                                    style::mobile_touch_target(),
                                )),
                        ),
                );
            }
            section = section.child(list);
        }
        body = body.child(section);
    } else {
        let reload = state.clone();
        body = body.child(dialog::actions().child(action(
            copy,
            MessageId::NavigatorHostProfilesReload,
            blocked,
            move || manager.busy.get(),
            move || manager.reload(&reload),
        )));
    }

    body.child(
        dialog::actions().child(with_availability(
            host_style::pill_action("link", Action::Primary)
                .flex_1()
                .test_id("host-manager-pair")
                .accessibility_label(move || {
                    Some(localize(copy, MessageId::NavigatorPairWithHost).into())
                })
                .disabled(blocked)
                .on_press(move || {
                    manager.client_pairing.reset_and_discover();
                    manager.show(Page::PairClient);
                })
                .child(text(move || {
                    localize(copy, MessageId::NavigatorPairWithHost)
                })),
            computed(move || manager.busy.get()),
        )),
    )
}

fn endpoint_hint(record: &ProfileRecord) -> Option<String> {
    match &record.configuration.endpoint {
        ProfileEndpoint::PairedTls { host, port, .. }
        | ProfileEndpoint::Remote { host, port, .. } => Some(format!("{host}:{port}")),
        ProfileEndpoint::Url { url } => Some(url.clone()),
        ProfileEndpoint::Unix { .. } => None,
    }
}
