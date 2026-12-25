//! Session selection remains available in an empty workspace.
use std::rc::Rc;

use morino_api::SessionKey;
use morino_i18n::message::{MessageId, UiText};
use morino_ui_kit::{
    design::FeedbackLevel,
    menu::{fit_menu_body, fit_menu_popup_style, reactive_menu_item_with_leading},
    style::{self, StatusLight, dimension, space},
};
use morino_ui_surface::{
    frame::navigation_blocked,
    plugin::{HostBridge, HostCommand, PlacementHint, SurfaceSlot},
};
use nsh_core::{overlay::Align, prelude::*};

use super::{SessionBinding, SessionTab, identity};
use crate::style::dimension::SESSION_CHOOSER_POPUP;

/// Observes `awaiting_create` + `awaiting_placement` so newly created sessions
/// open into the requested placement (`NewStage` or `AppendToStage`) exactly once.
pub(super) fn install_create_follower(state: Rc<SessionBinding>, host: HostBridge) {
    let scope = state.scope;
    let store = state.window.store;
    let awaiting = state.awaiting_create;
    let awaiting_placement = state.awaiting_placement;
    let guards = host.guards().clone();
    let changes = guards.snapshot();
    let blocked = computed(move || {
        changes.get();
        navigation_blocked(&guards)
    });
    let dispatch = host.clone();
    let open = Rc::new(
        move |key: &SessionKey, target_placement: Option<PlacementHint>| {
            if blocked.get_untracked()
                || scope.get_untracked().workspace.as_ref() != Some(&key.workspace)
                || !store.with_untracked(|s| s.row(key).is_some())
            {
                return;
            }
            let placement = target_placement.unwrap_or(PlacementHint::NewStage);
            dispatch.dispatch(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource: identity::resource(key),
                placement,
            });
        },
    );
    let follow = open;
    effect(move || {
        let Some(sequence) = awaiting.get() else {
            return;
        };
        if blocked.get() {
            return;
        }
        let (created, settled) = store.with(|s| (s.created.clone(), s.creation_settled));
        if let Some((id, key)) = created
            && id == sequence
        {
            if !store.with(|s| s.row(&key).is_some()) {
                return;
            }
            if awaiting.get_untracked() != Some(sequence) {
                return;
            }
            let target_placement = awaiting_placement.get_untracked();
            untracked(|| {
                awaiting.set(None);
                awaiting_placement.set(None);
            });
            follow(&key, target_placement);
        } else if settled >= sequence {
            if awaiting.get_untracked() != Some(sequence) {
                return;
            }
            untracked(|| {
                awaiting.set(None);
                awaiting_placement.set(None);
            });
        }
    });
    effect(move || {
        scope.get();
        untracked(|| {
            awaiting.set(None);
            awaiting_placement.set(None);
        });
    });
}

pub(super) fn controls(state: Rc<SessionBinding>, host: HostBridge) -> AnyElement {
    let scope = state.scope;
    let store = state.window.store;
    let copy = host.snapshot.locale;
    let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
    let feedback = host.clone();
    let error = computed(move || store.with(|s| s.error.clone()));
    effect(move || {
        if let Some(message) = error.get() {
            feedback.dispatch(HostCommand::ShowToast {
                message: UiText::verbatim(message),
                level: FeedbackLevel::Error,
            });
        }
    });
    install_create_follower(state.clone(), host.clone());
    let guards = host.guards().clone();
    let changes = guards.snapshot();
    let blocked = computed(move || {
        changes.get();
        navigation_blocked(&guards)
    });
    let dispatch = host.clone();
    let open = Rc::new(
        move |key: &SessionKey, target_placement: Option<PlacementHint>| {
            if blocked.get_untracked()
                || scope.get_untracked().workspace.as_ref() != Some(&key.workspace)
                || !store.with_untracked(|s| s.row(key).is_some())
            {
                return;
            }
            let placement = target_placement.unwrap_or(PlacementHint::NewStage);
            dispatch.dispatch(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource: identity::resource(key),
                placement,
            });
        },
    );
    let choices = computed(move || {
        let workspace = scope.get().workspace;
        store.with(|s| {
            s.rows
                .iter()
                .filter(|r| Some(&r.key.workspace) == workspace.as_ref())
                .map(|r| r.key.clone())
                .collect::<Vec<_>>()
        })
    });
    let menu_height = signal(None::<f32>);
    let status_state = state.clone();
    view()
        .flex_row()
        .items_center()
        .gap(px(space::XS))
        .child(
            morino_ui_kit::occlusion::menu()
                .placement(Placement::Bottom)
                .align(Align::End)
                .offset(Points(space::XS))
                .popup_style(move |s| {
                    fit_menu_popup_style(
                        s,
                        menu_height,
                        dimension::MENU_MIN_WIDTH,
                        SESSION_CHOOSER_POPUP,
                    )
                })
                .trigger(
                    style::disclosure_action("chevron-down")
                        .label(move || tr(MessageId::ShellChooseSession))
                        .disabled_style(move |s| {
                            s.opacity(move || {
                                style::availability_opacity(choices.with(Vec::is_empty), 1.0)
                            })
                        })
                        .disabled(move || blocked.get() || choices.with(Vec::is_empty)),
                )
                .child(fit_menu_body(menu_height).child(each(
                    move || choices.get(),
                    |key| key.clone(),
                    move |key, _| {
                        let open = open.clone();
                        let session_key = key.get_untracked();
                        let status = status_state.tab_status(Some(session_key.clone()));
                        let leading = move || {
                            let tab = {
                                let facts = store.with(|s| s.tab_facts(&session_key, None));
                                SessionTab {
                                    facts,
                                    state: None,
                                    copy: Some(copy),
                                }
                            };
                            let status_light = when(
                                move || status.get() != StatusLight::Normal,
                                move || {
                                    view()
                                        .flex_none()
                                        .accessible(true)
                                        .label(move || -> SharedString {
                                            copy.with(|i| {
                                                i.borrow_mut().tr(status_message(status.get()), &[])
                                            })
                                            .into()
                                        })
                                        .child(style::status_light(status))
                                },
                            );
                            view()
                                .flex_row()
                                .flex_none()
                                .items_center()
                                .gap(px(dimension::TAB_STATUS_GAP))
                                .child(status_light)
                                .child(tab.decoration())
                                .into_element()
                        };
                        reactive_menu_item_with_leading(leading, move || {
                            store.with(|s| {
                                SessionTab {
                                    facts: s.tab_facts(&key.get(), None),
                                    state: None,
                                    copy: Some(copy),
                                }
                                .title()
                            })
                        })
                        .on_select(move || open(&key.get_untracked(), None))
                    },
                ))),
        )
        .into_element()
}

fn status_message(status: StatusLight) -> MessageId {
    match status {
        StatusLight::Error => MessageId::NavigatorStatusError,
        StatusLight::Running => MessageId::NavigatorStatusRunning,
        StatusLight::Done => MessageId::NavigatorStatusDone,
        StatusLight::Normal => MessageId::NavigatorStatusNormal,
    }
}
