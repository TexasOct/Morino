//! Host manager list page: local host, attached host, and saved profile cards.

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_component::{badge::connection_dot, surface::item_card};
use octarium_ui_surface::frame::dialog;
use octarium_ui_theme::style::{
    self, ColorRole, ModernStyled, dimension, shape, space, typography,
};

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
    item_card()
        .rounded(px(shape::MEDIA))
        .border(px(0.0))
        .bg(style::neutral(style::surface::BADGE))
        .test_id("host-manager-local")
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
            text(move || {
                let id = model.with(|m| status(HostTarget::Local.row(&m.daemons)));
                localize(copy, id)
            })
            .modern_secondary(),
        )
        .child(dialog::actions().child(action(
            copy,
            MessageId::NavigatorHostDetails,
            blocked,
            move || manager.busy.get(),
            move || manager.inspect(HostTarget::Local),
        )))
}

pub(super) fn attached_row(
    state: &ShellState,
    manager: HostManager,
    copy: Locale,
    blocked: impl Fn() -> bool + Copy + 'static,
) -> Option<View> {
    let model = state.link.model.get();
    let row = HostTarget::Attached.row(&model.daemons)?;
    Some(
        item_card()
            .rounded(px(shape::MEDIA))
            .border(px(0.0))
            .bg(style::neutral(style::surface::BADGE))
            .child(
                text(
                    row.hostname
                        .clone()
                        .unwrap_or_else(|| localize(copy, MessageId::NavigatorHostAttached)),
                )
                .modern_type(typography::PROJECT)
                .truncate(),
            )
            .child(text(localize(copy, status(Some(row)))).modern_secondary())
            .child(dialog::actions().child(action(
                copy,
                MessageId::NavigatorHostDetails,
                blocked,
                move || manager.busy.get(),
                move || manager.inspect(HostTarget::Attached),
            ))),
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
                        let online = computed(move || {
                            model.with(|m| {
                                m.daemons
                                    .iter()
                                    .any(|row| row.id.as_ref() == Some(&profile) && row.connected)
                            })
                        });
                        item_card()
                            .rounded(px(shape::MEDIA))
                            .border(px(0.0))
                            .bg(style::neutral(style::surface::BADGE))
                            .child(
                                view()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(
                                        text(record.configuration.label.clone())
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
                                                    localize(
                                                        copy,
                                                        if online.get() {
                                                            MessageId::NavigatorHostOnline
                                                        } else {
                                                            MessageId::NavigatorHostOffline
                                                        },
                                                    )
                                                })
                                                .modern_secondary(),
                                            ),
                                    ),
                            )
                            .child(
                                dialog::actions()
                                    .child(action(
                                        copy,
                                        MessageId::NavigatorHostDetails,
                                        blocked,
                                        move || manager.busy.get(),
                                        move || manager.inspect(target.clone()),
                                    ))
                                    .child(action(
                                        copy,
                                        MessageId::NavigatorHostEdit,
                                        blocked,
                                        move || manager.busy.get(),
                                        move || manager.show(Page::Edit(edit.clone())),
                                    ))
                                    .child(action(
                                        copy,
                                        MessageId::NavigatorHostDelete,
                                        blocked,
                                        move || manager.busy.get(),
                                        move || manager.show(Page::Remove(remove.clone())),
                                    )),
                            )
                    })
                    .collect::<Vec<_>>(),
            )
            .into_element()
    })
    .child(dialog::actions().child(action(
        copy,
        MessageId::NavigatorHostAdd,
        blocked,
        move || manager.busy.get(),
        move || manager.show(Page::Add),
    )))
}
