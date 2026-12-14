//! Session selection and creation remain available in an empty workspace.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_i18n::message::{MessageId, UiText};
use octarium_ui_component::menu::reactive_menu_item;
use octarium_ui_surface::{
    frame::navigation_blocked,
    plugin::{HostBridge, HostCommand, PlacementHint, SurfaceSlot},
};
use octarium_ui_theme::{
    design::FeedbackLevel,
    style::{self, ModernStyled, space},
};

use super::{SessionBinding, SessionTab, identity};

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
    let awaiting = state.awaiting_create;
    let awaiting_leaf = state.awaiting_leaf;
    let guards = host.guards().clone();
    let changes = guards.snapshot();
    let blocked = computed(move || {
        changes.get();
        navigation_blocked(&guards)
    });
    let dispatch = host.clone();
    let open = Rc::new(
        move |key: &octarium_api::SessionKey,
              target_leaf: Option<octarium_ui_surface::frame::LeafId>| {
            if blocked.get_untracked()
                || scope.get_untracked().workspace.as_ref() != Some(&key.workspace)
                || !store.with_untracked(|s| s.row(key).is_some())
            {
                return;
            }
            let placement = if let Some(leaf) = target_leaf {
                dispatch.dispatch(HostCommand::FocusLeaf(leaf));
                PlacementHint::ActivePane
            } else {
                PlacementHint::ReuseOrActive
            };
            dispatch.dispatch(HostCommand::OpenPanel {
                slot: SurfaceSlot::Tiling,
                resource: identity::resource(key),
                placement,
            });
        },
    );
    let follow = open.clone();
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
            let target_leaf = awaiting_leaf.get_untracked();
            awaiting.set(None);
            awaiting_leaf.set(None);
            follow(&key, target_leaf);
        } else if settled >= sequence {
            awaiting.set(None);
            awaiting_leaf.set(None);
        }
    });
    effect(move || {
        scope.get();
        awaiting.set(None);
        awaiting_leaf.set(None);
    });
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
    let handle = state.handle.clone();
    let available = handle.is_some();
    let sending = state.drafts.busy;
    let unavailable = computed(move || {
        !available
            || sending.get()
            || awaiting.get().is_some()
            || scope.with(|s| s.workspace.is_none() || s.service.is_none())
            || store.with(|s| s.creating.is_some())
    });
    let disabled = move || blocked.get() || unavailable.get();
    view()
        .flex_row()
        .items_center()
        .gap(px(space::XS))
        .child(
            octarium_ui_theme::occlusion::menu()
                .popup_style(|s| s.modern_menu_card())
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
                .child(each(
                    move || choices.get(),
                    |key| key.clone(),
                    move |key, _| {
                        let open = open.clone();
                        reactive_menu_item(Some("message-square"), move || {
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
                )),
        )
        .child(
            style::disclosure_action("plus")
                .label(move || tr(MessageId::ShellCreateSession))
                .disabled_style(move |s| {
                    s.opacity(move || style::availability_opacity(unavailable.get(), 1.0))
                })
                .disabled(disabled)
                .on_press(move || {
                    if disabled() {
                        return;
                    }
                    let (Some(handle), Some(workspace)) =
                        (&handle, scope.get_untracked().workspace)
                    else {
                        return;
                    };
                    awaiting_leaf.set(None);
                    if let Err(error) =
                        crate::window::create_session(handle, workspace, awaiting, None, |_, _| {})
                    {
                        host.dispatch(HostCommand::ShowToast {
                            message: UiText::verbatim(error),
                            level: FeedbackLevel::Error,
                        });
                    }
                }),
        )
        .into_element()
}
