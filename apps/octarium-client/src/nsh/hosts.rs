//! Host management modal and sidebar host switcher.
//! Saved connections and daemon-owned settings have separate receipts.

pub(in crate::nsh) mod details;
pub(in crate::nsh) mod editor;
pub(in crate::nsh) mod list;
pub(in crate::nsh) mod manager;
pub(in crate::nsh) mod secure_listener;
pub(in crate::nsh) mod selector;

use std::cell::RefCell;

use details::{Detail, HostTarget};
use editor::{action, localize, name_form, profile_form};
use list::{attached_row, local_row, profile_list};
use manager::Page;
use nsh_core::{keymap::When, prelude::*};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::button::with_availability;
use octarium_ui_kit::{
    occlusion::{modal as occlusion_modal, region},
    style::{self, ColorRole, dimension, space},
};
use octarium_ui_surface::{
    frame::dialog,
    plugin::{GuardKind, GuardLease},
};

use crate::nsh::{app::Locale, shell::ShellState};

pub(in crate::nsh) use manager::{HostManager, offline_choices};
pub(in crate::nsh) use selector::host_menu_pill;

pub(in crate::nsh) fn modal(state: ShellState, copy: Locale) -> impl IntoElement {
    let manager = use_context::<HostManager>().expect("host manager");
    let name_composing = signal(false);
    let address_composing = signal(false);
    let composing = move || name_composing.get() || address_composing.get();
    let tr = move |id| localize(copy, id);
    let guards = state.read(|s| s.guards().clone());
    let ime_guard = stored(RefCell::new(None::<GuardLease>));
    effect(move || {
        let active = manager.open.get() && (name_composing.get() || address_composing.get());
        ime_guard.with(|slot| {
            let mut slot = slot.borrow_mut();
            if active {
                if slot.is_none() {
                    *slot = Some(guards.acquire(GuardKind::ImeComposition));
                }
            } else {
                slot.take();
            }
        });
    });
    if state.link.connection.is_some() {
        let state = state.clone();
        set_interval(std::time::Duration::from_millis(100), move || {
            manager.poll(|| tr(MessageId::NavigatorHostProfilesUnavailable));
            let local_visible = manager.open.get_untracked()
                && manager
                    .page
                    .with_untracked(|page| matches!(page, Page::Details(HostTarget::Local)));
            manager.secure_listener.poll(&state, local_visible);
        });
    }
    let scrim = region(move || manager.open.get());
    let card = region(move || manager.open.get());
    when(
        move || manager.open.get(),
        move || {
            cleanup(move || manager.close());
            name_composing.set(false);
            address_composing.set(false);
            if state.link.connection.is_some() {
                manager.reload(&state);
            }
            let dismiss = move || {
                if !composing() && !manager.busy.get_untracked() {
                    manager.close();
                }
            };
            on_key_with(
                "escape",
                KeyOptions {
                    when: When::Always,
                    repeat: false,
                    pass_through: false,
                    ..Default::default()
                },
                move |_| dismiss(),
            );
            let close = element_ref();
            let focused = stored(std::cell::Cell::new(false));
            let reload = state.clone();
            let form_state = state.clone();
            let page_title = move || {
                tr(match manager.page.get() {
                    Page::List => MessageId::NavigatorHostManage,
                    Page::Details(_) => MessageId::NavigatorHostDetails,
                    Page::Project(..) => MessageId::NavigatorProjects,
                    Page::Name {
                        project: Some(_), ..
                    } => MessageId::NavigatorRenameProject,
                    Page::Name { .. } => MessageId::NavigatorHostName,
                    Page::Add => MessageId::NavigatorHostAdd,
                    Page::Edit(_) => MessageId::NavigatorHostEdit,
                    Page::Remove(_) => MessageId::NavigatorHostDelete,
                })
            };
            dialog::overlay(50)
                .test_id("host-manager")
                .label(move || SharedString::from(page_title()))
                .child(when(|| true, occlusion_modal))
                .child(dialog::backdrop().element_ref(&scrim).on_press(dismiss))
                .child(
                    dialog::card(480.0)
                        .element_ref(&card)
                        .on_layout(move |_: &Bounds<Points>| {
                            if !focused.with(|f| f.replace(true)) {
                                close.focus();
                            }
                        })
                        .child(
                            view()
                                .flex_row()
                                .flex_none()
                                .items_center()
                                .gap(px(space::SM))
                                .px(px(dimension::DIALOG_INSET))
                                .pt(px(dimension::DIALOG_INSET))
                                .child(dialog::heading("server", page_title).flex_1())
                                .child(with_availability(
                                    dialog::close_button()
                                        .element_ref(&close)
                                        .accessibility_label(move || {
                                            Some(tr(MessageId::NavigatorHostManagerClose).into())
                                        })
                                        .disabled(move || manager.busy.get() || composing())
                                        .on_press(dismiss),
                                    computed(move || manager.busy.get()),
                                )),
                        )
                        .child(
                            style::quiet_scroll().flex_shrink(1.0).min_h(px(0.0)).child(
                                view()
                                    .flex_col()
                                    .flex_none()
                                    .px(px(dimension::DIALOG_INSET))
                                    .pb(px(dimension::DIALOG_INSET))
                                    .pt(px(space::LG))
                                    .gap(px(space::MD))
                                    .child(when(
                                        move || manager.busy.get(),
                                        move || {
                                            dialog::notice(
                                                "loader-circle",
                                                move || tr(MessageId::NavigatorHostProfilesPending),
                                                ColorRole::Muted,
                                            )
                                        },
                                    ))
                                    .child(dynamic(move || {
                                        let page = manager.page.get();
                                        let body = view().flex_col().gap(px(space::MD)).w_full();
                                        let catalog = manager.catalog.get();
                                        let blocked = move || manager.busy.get() || composing();
                                        let detail = Detail {
                                            state: &form_state,
                                            manager,
                                            copy,
                                            blocked,
                                        };
                                        match page {
                                            Page::List => {
                                                let body = body
                                                    .child(local_row(
                                                        &form_state,
                                                        manager,
                                                        copy,
                                                        blocked,
                                                    ))
                                                    .child(attached_row(
                                                        &form_state,
                                                        manager,
                                                        copy,
                                                        blocked,
                                                    ));
                                                if let Some(catalog) = catalog {
                                                    profile_list(
                                                        body,
                                                        &catalog,
                                                        manager,
                                                        copy,
                                                        blocked,
                                                        &form_state,
                                                    )
                                                } else {
                                                    body.child(dialog::actions().child(action(
                                                        copy,
                                                        MessageId::NavigatorHostProfilesReload,
                                                        move || manager.busy.get() || composing(),
                                                        move || manager.busy.get(),
                                                        {
                                                            let reload = reload.clone();
                                                            move || manager.reload(&reload)
                                                        },
                                                    )))
                                                }
                                            }
                                            Page::Details(target) => {
                                                detail.host(body, target, catalog.as_ref())
                                            }
                                            Page::Project(target, project) => {
                                                detail.project(body, target, project)
                                            }
                                            Page::Name {
                                                target,
                                                scope,
                                                project,
                                            } => name_form(
                                                body,
                                                &form_state,
                                                manager,
                                                copy,
                                                blocked,
                                                target,
                                                scope,
                                                project,
                                                name_composing,
                                            ),
                                            Page::Add | Page::Edit(_) | Page::Remove(_) => {
                                                let Some(catalog) = catalog else {
                                                    return body;
                                                };
                                                profile_form(
                                                    body,
                                                    manager,
                                                    copy,
                                                    form_state.clone(),
                                                    catalog.revision,
                                                    page,
                                                    name_composing,
                                                    address_composing,
                                                    blocked,
                                                )
                                            }
                                        }
                                    })),
                            ),
                        ),
                )
                .into_element()
        },
    )
}

#[cfg(all(test, target_os = "macos"))]
mod tests;
