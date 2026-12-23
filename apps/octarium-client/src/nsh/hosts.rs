//! Host management modal and sidebar host switcher.
//! Saved connections and daemon-owned settings have separate receipts.

use std::{
    cell::{Cell, RefCell},
    time::Duration,
};
pub(in crate::nsh) mod details;
pub(in crate::nsh) mod editor;
pub(in crate::nsh) mod list;
pub(in crate::nsh) mod manager;
pub(in crate::nsh) mod pairing;
pub(in crate::nsh) mod selector;
mod style;

use details::{Detail, HostTarget};
use editor::{localize, name_form, profile_form};
use list::{mobile_list, rail};
pub(in crate::nsh) use manager::HostManager;
use manager::Page;
use nsh_core::{keymap::When, prelude::*};
use octarium_i18n::message::MessageId;
use octarium_ui_kit::{
    button::with_availability,
    occlusion::{self, region},
    style::{
        self as kit_style, ColorRole, ModernStyled, SurfaceRole, dimension, motion, space,
        typography, weight,
    },
};
use octarium_ui_surface::{
    frame::dialog::{self, Action},
    plugin::{GuardKind, GuardLease},
};
use pairing::ClientStep;
pub(in crate::nsh) use selector::host_menu_pill;

use crate::nsh::{app::Locale, shell::ShellState};

fn host_display_name(
    state: &ShellState,
    manager: HostManager,
    copy: Locale,
    target: &HostTarget,
) -> String {
    let catalog = manager.catalog.get();
    if let HostTarget::Remote(id) = target
        && let Some(label) = catalog
            .as_ref()
            .and_then(|c| c.get(id))
            .map(|r| r.configuration.label.clone())
    {
        return label;
    }
    state.link.model.with(|m| {
        target
            .row(&m.daemons)
            .and_then(|r| r.hostname.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                localize(
                    copy,
                    match target {
                        HostTarget::Local => MessageId::NavigatorHostLocal,
                        HostTarget::Attached => MessageId::NavigatorHostAttached,
                        HostTarget::Remote(_) => MessageId::NavigatorHostRemote,
                    },
                )
            })
    })
}

fn page_title(copy: Locale, manager: HostManager, page: &Page) -> String {
    localize(
        copy,
        match page {
            Page::List => MessageId::NavigatorHostManage,
            Page::Details(_) => MessageId::NavigatorHostDetails,
            Page::Devices(_) => MessageId::NavigatorPairDevicesTitle,
            Page::Projects(_) => MessageId::NavigatorProjects,
            Page::Name {
                project: Some(_), ..
            } => MessageId::NavigatorRenameProject,
            Page::Name { .. } => MessageId::NavigatorHostName,
            Page::Edit(_) => MessageId::NavigatorHostEdit,
            Page::Remove(_) => MessageId::NavigatorHostDelete,
            Page::PairHost { .. } => MessageId::NavigatorPairNewDevice,
            Page::PairClient if manager.client_pairing.step.get() == ClientStep::Code => {
                MessageId::NavigatorPairCodeLabel
            }
            Page::PairClient => MessageId::NavigatorPairWithHost,
        },
    )
}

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
        set_interval(Duration::from_millis(100), move || {
            manager.poll(|| tr(MessageId::NavigatorHostProfilesUnavailable));
            let open = manager.open.get_untracked();
            let (pair_target, pair_client_visible) = manager.page.with_untracked(|page| {
                if !open {
                    return (None, false);
                }
                let desktop = !kit_style::is_mobile_layout();
                match page {
                    Page::List if desktop => {
                        let target = manager.selected.get_untracked();
                        let pair =
                            crate::nsh::hosts::pairing::host_pairing_service(&state, &target)
                                .is_some()
                                .then_some(target);
                        (pair, false)
                    }
                    Page::Details(target) | Page::Devices(target) => {
                        let pair =
                            crate::nsh::hosts::pairing::host_pairing_service(&state, target)
                                .is_some()
                                .then(|| target.clone());
                        (pair, false)
                    }
                    Page::PairHost { target, .. } => (Some(target.clone()), false),
                    Page::PairClient => (None, true),
                    _ => (None, false),
                }
            });
            manager
                .host_pairing
                .poll(&state, copy, pair_target.as_ref());
            if pair_client_visible {
                manager.client_pairing.poll(&state, manager, copy);
            }
        });
    }
    let scrim = region(move || manager.open.get());
    let card = region(move || manager.open.get());
    let cleanup_state = state.clone();
    when(
        move || manager.open.get(),
        move || {
            let cleanup_state = cleanup_state.clone();
            cleanup(move || {
                manager.host_pairing.cancel(&cleanup_state);
                manager.close();
            });
            name_composing.set(false);
            address_composing.set(false);
            if state.link.connection.is_some() {
                manager.reload(&state);
            }
            let dismiss_modal = move || {
                if !composing() && !manager.busy.get_untracked() {
                    manager.close();
                }
            };
            let esc_state = state.clone();
            let handle_back_or_dismiss = move || {
                if composing() || manager.busy.get_untracked() {
                    return;
                }
                let page = manager.page.get_untracked();
                if matches!(page, Page::PairClient)
                    && manager.client_pairing.step.get_untracked() == ClientStep::Code
                    && manager.client_pairing.waiting_host.get_untracked().is_none()
                {
                    manager.client_pairing.back_to_select();
                } else if HostManager::is_subdialog(&page) {
                    manager.dismiss_subdialog(&esc_state);
                } else if let Page::Devices(target) | Page::Projects(target) = page {
                    manager.inspect(target);
                } else if kit_style::is_mobile_layout() && matches!(page, Page::Details(_)) {
                    manager.show(Page::List);
                } else {
                    manager.close();
                }
            };
            let esc_handler = handle_back_or_dismiss.clone();
            on_key_with(
                "escape",
                KeyOptions {
                    when: When::Always,
                    repeat: false,
                    pass_through: false,
                    ..Default::default()
                },
                move |_| esc_handler(),
            );
            let back_handler = handle_back_or_dismiss.clone();
            on_back_press(move || {
                back_handler();
                true
            });
            let close = element_ref();
            let focused = stored(Cell::new(false));
            let detail_motion = motion();
            let prev_detail_key = stored(RefCell::new(None::<(HostTarget, u8)>));
            let detail_state = state.clone();
            effect(move || {
                let target = manager.selected.get();
                let subpage = match manager.page.get() {
                    Page::Devices(_) => 1,
                    Page::Projects(_) => 2,
                    _ => 0,
                };
                let key = (target, subpage);
                let changed = prev_detail_key.with(|slot| {
                    let prev = slot.replace(Some(key.clone()));
                    prev.is_some() && prev.as_ref() != Some(&key)
                });
                if changed && !reduce_motion() {
                    detail_motion.value(MotionChannel::Opacity).set(0.0);
                    detail_motion
                        .value(MotionChannel::TranslateY)
                        .set(motion::TAB_CONTENT_SLIDE);
                    let _ = detail_motion.play(
                        MotionSpec::new(
                            KeyframeTiming::new(motion::FAST_MS).easing(Easing::EaseOut),
                        )
                        .values(MotionChannel::Opacity, [0.0, 1.0])
                        .values(MotionChannel::TranslateY, [motion::TAB_CONTENT_SLIDE, 0.0]),
                    );
                }
            });
            let modal_label = move || page_title(copy, manager, &manager.page.get());
            let blocked = move || manager.busy.get() || composing();
            let subdialog_dismiss_state = state.clone();
            let mobile_back_state = state.clone();
            dialog::overlay(50)
                .test_id("host-manager")
                .label(move || SharedString::from(modal_label()))
                .child(when(|| true, occlusion::modal))
                .child(dialog::backdrop().element_ref(&scrim).on_press(
                    move |event: &PressEvent| {
                        // On macOS, clicking the top titlebar drag strip to raise or focus an
                        // inactive window must not dismiss the host/pairing modal.
                        #[cfg(target_os = "macos")]
                        if event.clicks > 0 && event.page_position.y.0 < dimension::WINDOW_HEADER {
                            return;
                        }
                        let _ = event;
                        dismiss_modal();
                    },
                ))
                .child(dynamic(move || {
                    let blocked_val = blocked;
                    let form_state = detail_state.clone();
                    if kit_style::is_mobile_layout() {
                        // Mobile Push/Pop NavStack inside a bottom sheet.
                        let mobile_back = mobile_back_state.clone();
                        let title_state = form_state.clone();
                        return dialog::card(480.0)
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
                                    .px(px(space::MOBILE_PAGE_X))
                                    .pt(px(space::SM))
                                    .pb(px(space::SM))
                                    .child(when(
                                        move || !matches!(manager.page.get(), Page::List),
                                        {
                                            let mobile_back = mobile_back.clone();
                                            move || {
                                                let mobile_back = mobile_back.clone();
                                                style::circle_nav_button(
                                                    "arrow-left",
                                                    move || tr(MessageId::NavigatorHostBack),
                                                    blocked_val,
                                                    computed(move || manager.busy.get()),
                                                    move || {
                                                        let p = manager.page.get_untracked();
                                                        if matches!(p, Page::PairClient)
                                                            && manager
                                                                .client_pairing
                                                                .step
                                                                .get_untracked()
                                                                == ClientStep::Code
                                                            && manager
                                                                .client_pairing
                                                                .waiting_host
                                                                .get_untracked()
                                                                .is_none()
                                                        {
                                                            manager.client_pairing.back_to_select();
                                                        } else if HostManager::is_subdialog(&p) {
                                                            manager.dismiss_subdialog(&mobile_back);
                                                        } else if let Page::Devices(t)
                                                        | Page::Projects(t) = p
                                                        {
                                                            manager.inspect(t);
                                                        } else {
                                                            manager.show(Page::List);
                                                        }
                                                    },
                                                )
                                            }
                                        },
                                    ))
                                    .child(
                                        text(move || {
                                            let p = manager.page.get();
                                            match &p {
                                                Page::PairHost { target, .. } => format!(
                                                    "{} · {}",
                                                    page_title(copy, manager, &p),
                                                    host_display_name(
                                                        &title_state,
                                                        manager,
                                                        copy,
                                                        target,
                                                    )
                                                ),
                                                Page::Devices(target) | Page::Projects(target) => {
                                                    host_display_name(
                                                        &title_state,
                                                        manager,
                                                        copy,
                                                        target,
                                                    )
                                                }
                                                Page::Details(_) => {
                                                    tr(MessageId::NavigatorHostRemote)
                                                }
                                                _ => page_title(copy, manager, &p),
                                            }
                                        })
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .modern_type(typography::MOBILE_BAR_TITLE)
                                        .font_weight(weight::STRONG)
                                        .text_color(kit_style::color(ColorRole::Text))
                                        .truncate(),
                                    )
                                    .child(with_availability(
                                        style::circle_close_button()
                                            .element_ref(&close)
                                            .accessibility_label(move || {
                                                Some(tr(MessageId::NavigatorHostManagerClose).into())
                                            })
                                            .disabled(blocked_val)
                                            .on_press(dismiss_modal),
                                        computed(move || manager.busy.get()),
                                    )),
                            )
                            .child(
                                kit_style::quiet_scroll().flex_shrink(1.0).min_h(px(0.0)).child(
                                    view()
                                        .flex_col()
                                        .flex_none()
                                        .px(px(space::MOBILE_PAGE_X))
                                        .pb(px(space::XL))
                                        .pt(px(space::MOBILE_SECTION_GAP))
                                        .gap(px(space::MOBILE_GROUP_GAP))
                                        .child(when(
                                            move || manager.busy.get(),
                                            move || {
                                                dialog::notice(
                                                    "loader-circle",
                                                    move || {
                                                        tr(MessageId::NavigatorHostProfilesPending)
                                                    },
                                                    ColorRole::Muted,
                                                )
                                            },
                                        ))
                                        .child(view().w_full().bind_motion(&detail_motion).child(
                                            dynamic(move || {
                                                let page = manager.page.get();
                                                let body = view()
                                                    .flex_col()
                                                    .gap(px(space::MOBILE_GROUP_GAP))
                                                    .w_full();
                                                let catalog = manager.catalog.get();
                                                let detail = Detail {
                                                    state: &form_state,
                                                    manager,
                                                    copy,
                                                    blocked: blocked_val,
                                                };
                                                match page {
                                                    Page::List => mobile_list(
                                                        body,
                                                        catalog.as_ref(),
                                                        manager,
                                                        copy,
                                                        blocked_val,
                                                        &form_state,
                                                    ),
                                                    Page::Details(target) => {
                                                        detail.host(body, target, catalog.as_ref())
                                                    }
                                                    Page::Devices(target) => {
                                                        detail.devices(body, target)
                                                    }
                                                    Page::Projects(target) => {
                                                        detail.projects(body, target)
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
                                                        blocked_val,
                                                        target,
                                                        scope,
                                                        project,
                                                        name_composing,
                                                    ),
                                                    Page::PairHost { target, .. } => {
                                                        let bs = form_state.clone();
                                                        manager.host_pairing.host_view(
                                                            &form_state,
                                                            target,
                                                            copy,
                                                            blocked_val,
                                                            move || {
                                                                manager.dismiss_subdialog(&bs)
                                                            },
                                                        )
                                                    }
                                                    Page::PairClient => {
                                                        let bs = form_state.clone();
                                                        manager.client_pairing.client_view(
                                                            copy,
                                                            name_composing,
                                                            address_composing,
                                                            blocked_val,
                                                            move || {
                                                                manager.dismiss_subdialog(&bs)
                                                            },
                                                        )
                                                    }
                                                    Page::Edit(_) | Page::Remove(_) => {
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
                                                            blocked_val,
                                                        )
                                                    }
                                                }
                                            }),
                                        )),
                                ),
                            )
                            .into_element();
                    }

                    // Desktop Master–Detail workbench (760 × 560) + layered sub-dialogs.
                    let rail_state = form_state.clone();
                    let head_state = form_state.clone();
                    let pane_state = form_state.clone();
                    let sub_state = subdialog_dismiss_state.clone();
                    let detail_subpage = computed(move || match manager.page.get() {
                        Page::Devices(target) => Some((target, true)),
                        Page::Projects(target) => Some((target, false)),
                        _ => None,
                    });
                    let workbench = dialog::card(style::DESKTOP_WORKBENCH_WIDTH)
                        .h(px(style::DESKTOP_WORKBENCH_HEIGHT))
                        .flex_row()
                        .accessibility_elements_hidden(move || {
                            HostManager::is_subdialog(&manager.page.get())
                        })
                        .element_ref(&card)
                        .on_layout(move |_: &Bounds<Points>| {
                            if !focused.with(|f| f.replace(true)) {
                                close.focus();
                            }
                        })
                        .child(
                            // Left host rail (224pt)
                            view()
                                .flex_col()
                                .flex_none()
                                .w(px(style::DESKTOP_RAIL_WIDTH))
                                .h_full()
                                .min_h(px(0.0))
                                .bg(kit_style::surface_fill(SurfaceRole::Shell))
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_none()
                                        .items_center()
                                        .gap(px(space::SM - 1.0))
                                        .px(px(space::MD))
                                        .pt(px(space::MD))
                                        .pb(px(space::SM + 1.0))
                                        .child(
                                            kit_style::icon("server")
                                                .size(px(dimension::ICON - 1.0))
                                                .text_color(kit_style::color(ColorRole::Muted))
                                                .accessibility_elements_hidden(true),
                                        )
                                        .child(
                                            text(move || tr(MessageId::NavigatorHostManage))
                                                .modern_type(typography::PROJECT)
                                                .font_weight(weight::STRONG)
                                                .text_color(kit_style::color(ColorRole::Text))
                                                .truncate(),
                                        ),
                                )
                                .child(
                                    kit_style::quiet_scroll().flex_1().min_h(px(0.0)).child(
                                        dynamic(move || {
                                            let catalog = manager.catalog.get();
                                            rail(
                                                &rail_state,
                                                catalog.as_ref(),
                                                manager,
                                                copy,
                                                blocked_val,
                                            )
                                        }),
                                    ),
                                )
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_none()
                                        .items_center()
                                        .p(px(space::SM))
                                        .child(with_availability(
                                            style::pill_action("link", Action::Primary)
                                                .flex_1()
                                                .h(px(32.0))
                                                .min_w(px(0.0))
                                                .test_id("host-manager-pair")
                                                .accessibility_label(move || {
                                                    Some(
                                                        tr(MessageId::NavigatorPairWithHost).into(),
                                                    )
                                                })
                                                .disabled(blocked_val)
                                                .on_press(move || {
                                                    manager.client_pairing.reset_and_discover();
                                                    manager.show(Page::PairClient);
                                                })
                                                .child(
                                                    text(move || {
                                                        tr(MessageId::NavigatorPairWithHost)
                                                    })
                                                    .font_weight(weight::STRONG)
                                                    .truncate(),
                                                ),
                                            computed(move || manager.busy.get()),
                                        )),
                                ),
                        )
                        .child(
                            // Right detail pane
                            view()
                                .flex_col()
                                .flex_1()
                                .min_w(px(0.0))
                                .min_h(px(0.0))
                                .h_full()
                                .child(
                                    view()
                                        .flex_row()
                                        .flex_none()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(space::SM))
                                        .h(px(style::DETAIL_HEADER_HEIGHT))
                                        .pl(px(space::LG + 2.0))
                                        .pr(px(space::MD))
                                        .child(dynamic(move || {
                                            if let Some((target, _)) = detail_subpage.get() {
                                                let host_name = host_display_name(
                                                    &head_state,
                                                    manager,
                                                    copy,
                                                    &target,
                                                );
                                                let back_target = target.clone();
                                                view()
                                                    .flex_row()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .items_center()
                                                    .gap(px(space::XS))
                                                    .child(style::circle_nav_button(
                                                        "arrow-left",
                                                        move || tr(MessageId::NavigatorHostBack),
                                                        blocked_val,
                                                        computed(move || manager.busy.get()),
                                                        move || {
                                                            manager.inspect(back_target.clone())
                                                        },
                                                    ))
                                                    .child(
                                                        nsh_base::button()
                                                            .px(px(space::XS + 2.0))
                                                            .py(px(2.0))
                                                            .rounded_full()
                                                            .hover(|s| {
                                                                s.bg(kit_style::wash_surface())
                                                            })
                                                            .disabled(blocked_val)
                                                            .on_press(move || {
                                                                manager.inspect(target.clone())
                                                            })
                                                            .child(
                                                                text(host_name)
                                                                    .modern_type(typography::PROJECT)
                                                                    .font_weight(weight::MEDIUM)
                                                                    .text_color(kit_style::color(
                                                                        ColorRole::Muted,
                                                                    ))
                                                                    .truncate(),
                                                            ),
                                                    )
                                                    .into_element()
                                            } else {
                                                let role = match manager.selected.get() {
                                                    HostTarget::Local => MessageId::NavigatorHostLocal,
                                                    HostTarget::Attached => {
                                                        MessageId::NavigatorHostAttached
                                                    }
                                                    HostTarget::Remote(_) => {
                                                        MessageId::NavigatorHostRemote
                                                    }
                                                };
                                                text(move || tr(role))
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .modern_type(typography::SECONDARY)
                                                    .font_weight(weight::EMPHASIS)
                                                    .text_color(kit_style::color(ColorRole::Quiet))
                                                    .into_element()
                                            }
                                        }))
                                        .child(with_availability(
                                            style::circle_close_button()
                                                .element_ref(&close)
                                                .accessibility_label(move || {
                                                    Some(
                                                        tr(MessageId::NavigatorHostManagerClose)
                                                            .into(),
                                                    )
                                                })
                                                .disabled(blocked_val)
                                                .on_press(dismiss_modal),
                                            computed(move || manager.busy.get()),
                                        )),
                                )
                                .child(
                                    kit_style::quiet_scroll().flex_1().min_h(px(0.0)).child(
                                        view()
                                            .flex_col()
                                            .flex_none()
                                            .px(px(space::LG + 2.0))
                                            .pt(px(space::MD))
                                            .pb(px(space::LG + 2.0))
                                            .gap(px(space::MD))
                                            .child(when(
                                                move || manager.busy.get(),
                                                move || {
                                                    dialog::notice(
                                                        "loader-circle",
                                                        move || {
                                                            tr(
                                                                MessageId::NavigatorHostProfilesPending,
                                                            )
                                                        },
                                                        ColorRole::Muted,
                                                    )
                                                },
                                            ))
                                            .child(view().w_full().bind_motion(&detail_motion).child(
                                                dynamic(move || {
                                                    let catalog = manager.catalog.get();
                                                    let body = view()
                                                        .flex_col()
                                                        .gap(px(space::MD))
                                                        .w_full();
                                                    let detail = Detail {
                                                        state: &pane_state,
                                                        manager,
                                                        copy,
                                                        blocked: blocked_val,
                                                    };
                                                    match detail_subpage.get() {
                                                        Some((target, true)) => {
                                                            detail.devices(body, target)
                                                        }
                                                        Some((target, false)) => {
                                                            detail.projects(body, target)
                                                        }
                                                        None => detail.host(
                                                            body,
                                                            manager.selected.get(),
                                                            catalog.as_ref(),
                                                        ),
                                                    }
                                                }),
                                            )),
                                    ),
                                ),
                        );

                    let sub_overlay_state = sub_state.clone();
                    view()
                        .relative()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .max_w(percentage(1.0))
                        .max_h(percentage(1.0))
                        .child(workbench)
                        .child(when(
                            move || HostManager::is_subdialog(&manager.page.get()),
                            move || {
                                let sub_scrim_state = sub_overlay_state.clone();
                                let sub_close_state = sub_overlay_state.clone();
                                let sub_body_state = sub_overlay_state.clone();
                                let sub_head_state = sub_overlay_state.clone();
                                let page = manager.page.get_untracked();
                                let width = match page {
                                    Page::PairHost { .. } | Page::PairClient => {
                                        style::SUBDIALOG_WIDTH
                                    }
                                    _ => style::SUBDIALOG_NARROW_WIDTH,
                                };
                                view()
                                    .absolute()
                                    .inset_0()
                                    .items_center()
                                    .justify_center()
                                    .p(px(space::LG))
                                    .child(
                                        dialog::backdrop().on_press(move || {
                                            if !blocked_val() {
                                                manager.dismiss_subdialog(&sub_scrim_state);
                                            }
                                        }),
                                    )
                                    .child(
                                        dialog::card(width)
                                            .child(
                                                view()
                                                    .flex_row()
                                                    .flex_none()
                                                    .items_center()
                                                    .gap(px(space::SM))
                                                    .pl(px(space::LG))
                                                    .pr(px(space::MD))
                                                    .pt(px(space::MD))
                                                    .pb(px(space::SM))
                                                    .child(when(
                                                        move || {
                                                            matches!(
                                                                manager.page.get(),
                                                                Page::PairClient
                                                            ) && manager.client_pairing.step.get()
                                                                == ClientStep::Code
                                                        },
                                                        move || {
                                                            style::circle_nav_button(
                                                                "arrow-left",
                                                                move || {
                                                                    tr(MessageId::NavigatorHostBack)
                                                                },
                                                                move || {
                                                                    blocked_val()
                                                                        || manager
                                                                            .client_pairing
                                                                            .waiting_host
                                                                            .get()
                                                                            .is_some()
                                                                },
                                                                computed(move || {
                                                                    manager.busy.get()
                                                                        || manager
                                                                            .client_pairing
                                                                            .waiting_host
                                                                            .get()
                                                                            .is_some()
                                                                }),
                                                                move || {
                                                                    manager
                                                                        .client_pairing
                                                                        .back_to_select()
                                                                },
                                                            )
                                                        },
                                                    ))
                                                    .child(
                                                        view()
                                                            .flex_row()
                                                            .flex_1()
                                                            .min_w(px(0.0))
                                                            .items_baseline()
                                                            .gap(px(space::XS + 2.0))
                                                            .child(
                                                                text(move || {
                                                                    page_title(
                                                                        copy,
                                                                        manager,
                                                                        &manager.page.get(),
                                                                    )
                                                                })
                                                                .modern_type(typography::HEADING)
                                                                .font_weight(weight::STRONG)
                                                                .text_color(kit_style::color(
                                                                    ColorRole::Text,
                                                                ))
                                                                .truncate(),
                                                            )
                                                            .child(when(
                                                                move || {
                                                                    matches!(
                                                                        manager.page.get(),
                                                                        Page::PairHost { .. }
                                                                    )
                                                                },
                                                                move || {
                                                                    let st = sub_head_state.clone();
                                                                    text(move || {
                                                                        match manager.page.get() {
                                                                            Page::PairHost {
                                                                                target,
                                                                                ..
                                                                            } => format!(
                                                                                "· {}",
                                                                                host_display_name(
                                                                                    &st,
                                                                                    manager,
                                                                                    copy,
                                                                                    &target,
                                                                                )
                                                                            ),
                                                                            _ => String::new(),
                                                                        }
                                                                    })
                                                                    .modern_type(
                                                                        typography::SECONDARY,
                                                                    )
                                                                    .text_color(kit_style::color(
                                                                        ColorRole::Quiet,
                                                                    ))
                                                                    .truncate()
                                                                },
                                                            )),
                                                    )
                                                    .child(with_availability(
                                                        style::circle_close_button()
                                                            .accessibility_label(move || {
                                                                Some(
                                                                    tr(MessageId::NavigatorCancel)
                                                                        .into(),
                                                                )
                                                            })
                                                            .disabled(blocked_val)
                                                            .on_press(move || {
                                                                manager.dismiss_subdialog(
                                                                    &sub_close_state,
                                                                )
                                                            }),
                                                        computed(move || manager.busy.get()),
                                                    )),
                                            )
                                            .child(
                                                kit_style::quiet_scroll()
                                                    .flex_shrink(1.0)
                                                    .min_h(px(0.0))
                                                    .child(
                                                        view()
                                                            .flex_col()
                                                            .flex_none()
                                                            .px(px(space::LG))
                                                            .pt(px(space::SM))
                                                            .pb(px(space::LG))
                                                            .gap(px(space::MD - 2.0))
                                                            .child(dynamic(move || {
                                                                let p = manager.page.get();
                                                                let body = view()
                                                                    .flex_col()
                                                                    .gap(px(space::MD - 2.0))
                                                                    .w_full();
                                                                let catalog = manager.catalog.get();
                                                                match p {
                                                                    Page::PairHost {
                                                                        target,
                                                                        ..
                                                                    } => {
                                                                        let bs =
                                                                            sub_body_state.clone();
                                                                        manager
                                                                            .host_pairing
                                                                            .host_view(
                                                                                &sub_body_state,
                                                                                target,
                                                                                copy,
                                                                                blocked_val,
                                                                                move || {
                                                                                    manager.dismiss_subdialog(&bs)
                                                                                },
                                                                            )
                                                                    }
                                                                    Page::PairClient => {
                                                                        let bs =
                                                                            sub_body_state.clone();
                                                                        manager
                                                                            .client_pairing
                                                                            .client_view(
                                                                                copy,
                                                                                name_composing,
                                                                                address_composing,
                                                                                blocked_val,
                                                                                move || {
                                                                                    manager.dismiss_subdialog(&bs)
                                                                                },
                                                                            )
                                                                    }
                                                                    Page::Name {
                                                                        target,
                                                                        scope,
                                                                        project,
                                                                    } => name_form(
                                                                        body,
                                                                        &sub_body_state,
                                                                        manager,
                                                                        copy,
                                                                        blocked_val,
                                                                        target,
                                                                        scope,
                                                                        project,
                                                                        name_composing,
                                                                    ),
                                                                    Page::Edit(_)
                                                                    | Page::Remove(_) => {
                                                                        let Some(catalog) = catalog
                                                                        else {
                                                                            return body;
                                                                        };
                                                                        profile_form(
                                                                            body,
                                                                            manager,
                                                                            copy,
                                                                            sub_body_state.clone(),
                                                                            catalog.revision,
                                                                            p,
                                                                            name_composing,
                                                                            address_composing,
                                                                            blocked_val,
                                                                        )
                                                                    }
                                                                    _ => body,
                                                                }
                                                            })),
                                                    ),
                                            ),
                                    )
                            },
                        ))
                        .into_element()
                }))
                .into_element()
        },
    )
}

#[cfg(all(test, target_os = "macos"))]
mod tests;
