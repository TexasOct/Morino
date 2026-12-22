//! Host manager list page: local host, attached host, and saved profile cards.

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_kit::button::with_availability;
use octarium_ui_kit::style::{self, ColorRole, ModernStyled, dimension, shape, space, typography};
use octarium_ui_kit::{badge::connection_dot, surface::item_card};
use octarium_ui_surface::frame::dialog::{self, Action};

use super::{
    details::{HostTarget, status},
    editor::{action, localize},
    manager::{HostManager, Page},
};
use crate::{
    daemon::ProfileCatalog,
    nsh::{app::Locale, shell::ShellState},
};

pub(super) fn local_row(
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
    let pair_state = state.clone();
    item_card()
        .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
        .border(px(dimension::BORDER))
        .border_color(style::surface_border())
        .bg(style::surface_tint())
        .gap(px(space::SM))
        .test_id("host-manager-local")
        .child(
            view()
                .flex_col()
                .gap(px(2.0))
                .child(
                    text(move || {
                        model.with(|m| {
                            HostTarget::Local
                                .row(&m.daemons)
                                .and_then(|r| r.hostname.clone())
                                .unwrap_or_else(|| localize(copy, MessageId::NavigatorHostLocal))
                        })
                    })
                    .modern_type(typography::PROJECT)
                    .truncate(),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(dimension::DETAIL_GAP))
                        .child(connection_dot(move || online.get()))
                        .child(
                            text(move || {
                                let id = model.with(|m| status(HostTarget::Local.row(&m.daemons)));
                                format!(
                                    "{} · {}",
                                    localize(copy, MessageId::NavigatorHostLocal),
                                    localize(copy, id)
                                )
                            })
                            .modern_secondary(),
                        ),
                ),
        )
        .child(
            dialog::actions()
                .child(
                    action(
                        copy,
                        MessageId::NavigatorHostDetails,
                        blocked,
                        move || manager.busy.get(),
                        move || manager.inspect(HostTarget::Local),
                    )
                    .test_id("host-local-details"),
                )
                .child(when(
                    move || online.get(),
                    move || {
                        let pair_state = pair_state.clone();
                        with_availability(
                            dialog::action("link", Action::Neutral)
                                .test_id("host-pair-device-button")
                                .accessibility_label(move || {
                                    Some(localize(copy, MessageId::NavigatorPairNewDevice).into())
                                })
                                .disabled(blocked)
                                .on_press(move || {
                                    manager.host_pairing.begin(&pair_state, HostTarget::Local);
                                    manager.show(Page::PairHost {
                                        target: HostTarget::Local,
                                        return_to_details: false,
                                    });
                                })
                                .child(text(move || {
                                    localize(copy, MessageId::NavigatorPairNewDevice)
                                })),
                            computed(move || manager.busy.get()),
                        )
                    },
                )),
        )
}

pub(super) fn attached_row(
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
    let state = state.clone();
    when(
        move || has_attached.get(),
        move || {
            let pair_state = state.clone();
            item_card()
                .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                .border(px(dimension::BORDER))
                .border_color(style::surface_border())
                .bg(style::surface_tint())
                .child(
                    text(move || {
                        model.with(|m| {
                            HostTarget::Attached
                                .row(&m.daemons)
                                .and_then(|r| r.hostname.clone())
                                .unwrap_or_else(|| localize(copy, MessageId::NavigatorHostAttached))
                        })
                    })
                    .modern_type(typography::PROJECT)
                    .truncate(),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(dimension::DETAIL_GAP))
                        .child(connection_dot(move || online.get()))
                        .child(
                            text(move || {
                                let id =
                                    model.with(|m| status(HostTarget::Attached.row(&m.daemons)));
                                localize(copy, id)
                            })
                            .modern_secondary(),
                        ),
                )
                .child(
                    dialog::actions()
                        .child(action(
                            copy,
                            MessageId::NavigatorHostDetails,
                            blocked,
                            move || manager.busy.get(),
                            move || manager.inspect(HostTarget::Attached),
                        ))
                        .child(when(
                            move || online.get(),
                            move || {
                                let pair_state = pair_state.clone();
                                with_availability(
                                    dialog::action("link", Action::Neutral)
                                        .test_id("host-pair-device-button")
                                        .accessibility_label(move || {
                                            Some(
                                                localize(copy, MessageId::NavigatorPairNewDevice)
                                                    .into(),
                                            )
                                        })
                                        .disabled(blocked)
                                        .on_press(move || {
                                            manager
                                                .host_pairing
                                                .begin(&pair_state, HostTarget::Attached);
                                            manager.show(Page::PairHost {
                                                target: HostTarget::Attached,
                                                return_to_details: false,
                                            });
                                        })
                                        .child(text(move || {
                                            localize(copy, MessageId::NavigatorPairNewDevice)
                                        })),
                                    computed(move || manager.busy.get()),
                                )
                            },
                        )),
                )
        },
    )
}

pub(super) fn profile_list(
    body: View,
    catalog: &ProfileCatalog,
    manager: HostManager,
    copy: Locale,
    blocked: impl Fn() -> bool + Copy + 'static,
    state: &ShellState,
) -> View {
    let model = state.link.model;
    body.child(if catalog.profiles.is_empty() {
        dialog::notice(
            "server",
            move || localize(copy, MessageId::NavigatorHostProfilesEmpty),
            ColorRole::Muted,
        )
        .into_element()
    } else {
        view()
            .flex_col()
            .gap(px(space::XS))
            .children(
                catalog
                    .profiles
                    .iter()
                    .map(|record| {
                        let edit = record.clone();
                        let remove = record.clone();
                        let target = HostTarget::Remote(record.id.clone());
                        let profile = record.id.clone();
                        let pair_profile = record.id.clone();
                        let pair_target = target.clone();
                        let pair_state = state.clone();
                        let profile_label = record.configuration.label.clone();
                        let display_profile = record.id.clone();
                        let subtitle_profile = record.id.clone();
                        let endpoint_hint = match &record.configuration.endpoint {
                            crate::daemon::ProfileEndpoint::PairedTls { host, port, .. }
                            | crate::daemon::ProfileEndpoint::Remote { host, port, .. } => {
                                Some(format!("{host}:{port}"))
                            }
                            crate::daemon::ProfileEndpoint::Url { url } => Some(url.clone()),
                            crate::daemon::ProfileEndpoint::Unix { .. } => None,
                        };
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
                        item_card()
                            .adaptive_rounded(shape::CARD, shape::MOBILE_CARD)
                            .border(px(dimension::BORDER))
                            .border_color(style::surface_border())
                            .bg(style::surface_tint())
                            .gap(px(space::SM))
                            .child(
                                view()
                                    .flex_row()
                                    .items_start()
                                    .gap(px(space::SM))
                                    .child(
                                        view()
                                            .flex_col()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .gap(px(2.0))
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
                                                            .unwrap_or_else(|| {
                                                                profile_label.clone()
                                                            })
                                                    })
                                                })
                                                .modern_type(typography::PROJECT)
                                                .truncate(),
                                            )
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .items_center()
                                                    .gap(px(dimension::DETAIL_GAP))
                                                    .child(connection_dot(move || online.get()))
                                                    .child(
                                                        text(move || {
                                                            let addr = model
                                                                .with(|m| {
                                                                    m.daemons
                                                                        .iter()
                                                                        .find(|row| {
                                                                            row.id.as_ref()
                                                                                == Some(
                                                                                    &subtitle_profile,
                                                                                )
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
                                                            let remote_label = localize(
                                                                copy,
                                                                MessageId::NavigatorHostRemote,
                                                            );
                                                            let status_label = localize(
                                                                copy,
                                                                model.with(|m| {
                                                                    status(m.daemons.iter().find(
                                                                        |row| {
                                                                            row.id.as_ref()
                                                                                == Some(
                                                                                    &subtitle_profile,
                                                                                )
                                                                        },
                                                                    ))
                                                                }),
                                                            );
                                                            match addr {
                                                                Some(addr) => format!(
                                                                    "{remote_label} · {addr} · {status_label}"
                                                                ),
                                                                None => format!(
                                                                    "{remote_label} · {status_label}"
                                                                ),
                                                            }
                                                        })
                                                        .modern_secondary()
                                                        .truncate(),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        view()
                                            .flex_row()
                                            .flex_none()
                                            .items_center()
                                            .gap(px(space::XS))
                                            .child(with_availability(
                                                dialog::action("pencil", Action::Neutral)
                                                    .accessibility_label(move || {
                                                        Some(
                                                            localize(
                                                                copy,
                                                                MessageId::NavigatorHostEdit,
                                                            )
                                                            .into(),
                                                        )
                                                    })
                                                    .disabled(blocked)
                                                    .on_press(move || {
                                                        manager.show(Page::Edit(edit.clone()))
                                                    }),
                                                computed(move || manager.busy.get()),
                                            ))
                                            .child(with_availability(
                                                dialog::action("trash", Action::Danger)
                                                    .accessibility_label(move || {
                                                        Some(
                                                            localize(
                                                                copy,
                                                                MessageId::NavigatorHostDelete,
                                                            )
                                                            .into(),
                                                        )
                                                    })
                                                    .disabled(blocked)
                                                    .on_press(move || {
                                                        manager.show(Page::Remove(remove.clone()))
                                                    }),
                                                computed(move || manager.busy.get()),
                                            )),
                                    ),
                            )
                            .child(
                                dialog::actions()
                                    .child(
                                        action(
                                            copy,
                                            MessageId::NavigatorHostDetails,
                                            blocked,
                                            move || manager.busy.get(),
                                            move || manager.inspect(target.clone()),
                                        )
                                        .test_id("host-profile-details"),
                                    )
                                    .child(when(
                                        move || can_pair.get(),
                                        move || {
                                            let pair_state = pair_state.clone();
                                            let pair_target = pair_target.clone();
                                            with_availability(
                                                dialog::action("link", Action::Neutral)
                                                    .test_id("host-pair-device-button")
                                                    .accessibility_label(move || {
                                                        Some(
                                                            localize(
                                                                copy,
                                                                MessageId::NavigatorPairNewDevice,
                                                            )
                                                            .into(),
                                                        )
                                                    })
                                                    .disabled(blocked)
                                                    .on_press(move || {
                                                        manager
                                                            .host_pairing
                                                            .begin(&pair_state, pair_target.clone());
                                                        manager.show(Page::PairHost {
                                                            target: pair_target.clone(),
                                                            return_to_details: false,
                                                        });
                                                    })
                                                    .child(text(move || {
                                                        localize(
                                                            copy,
                                                            MessageId::NavigatorPairNewDevice,
                                                        )
                                                    })),
                                                computed(move || manager.busy.get()),
                                            )
                                        },
                                    )),
                            )
                    })
                    .collect::<Vec<_>>(),
            )
            .into_element()
    })
    .child(style::divider())
    .child(
        dialog::actions()
            .child(with_availability(
                dialog::action("link", Action::Primary)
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
            ))
            .child(with_availability(
                dialog::action("plus", Action::Neutral)
                    .accessibility_label(move || {
                        Some(localize(copy, MessageId::NavigatorHostAdd).into())
                    })
                    .disabled(blocked)
                    .on_press(move || manager.show(Page::Add))
                    .child(text(move || localize(copy, MessageId::NavigatorHostAdd))),
                computed(move || manager.busy.get()),
            )),
    )
}
