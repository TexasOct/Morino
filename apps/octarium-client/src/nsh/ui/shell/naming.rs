//! Window placement for the shared naming dialog.
use crate::nsh::window::feature_states;
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_theme::style::ColorRole;
use octarium_ui_window::naming::{NamingForm, naming_dialog};

use crate::nsh::window::{
    ViewState,
    rename::{NameError, Phase, Target},
};

#[cfg(test)]
mod tests;

pub(crate) fn naming(
    state: ViewState,
    copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    let current = state.naming;
    // Presentation identity, not just visibility, owns callbacks. A batched
    // hide/resume must replace the old native subtree without losing custody.
    each(
        move || {
            current.with(|n| {
                n.as_ref()
                    .filter(|n| n.visible.get())
                    .map(|n| n.token.clone())
                    .into_iter()
                    .collect::<Vec<_>>()
            })
        },
        Rc::as_ptr,
        move |_, _| {
            let Some(naming) = current.get_untracked() else {
                return view().into_element();
            };
            let value = naming.value;
            let composing = naming.composing;
            let phase = naming.phase;
            let model = state.model;
            let target = naming.capture.clone();
            let title = match &target {
                Target::Project(_) => MessageId::NavigatorRenameProject,
                Target::Workspace(_) => MessageId::NavigatorRenameWorkspace,
                Target::Session(_) => MessageId::NavigatorRenameSession,
            };
            let current_target = target.clone();
            let stores = feature_states().sessions_store();
            let available = computed(move || {
                let rows = stores
                    .map(octarium_ui_sessions::store::rows)
                    .unwrap_or_default();
                model.with(|m| current_target.current(m, &rows))
            });
            let validation =
                computed(move || model.with(|m| target.validate(m, value.get().trim())));
            let valid = computed(move || validation.get().is_ok());
            let submitted_invalid_name = signal(false);
            let busy = computed(move || {
                matches!(
                    phase.get(),
                    Some(Phase::Pending | Phase::Unknown(_) | Phase::Completed)
                )
            });
            let guarded = state.clone();
            let token = naming.token.clone();
            let enter = state.clone();
            let cancel = state.clone();
            let check = state.clone();
            let tr = move |id| copy.with(|i| i.borrow_mut().tr(id, &[]));
            naming_dialog(
                NamingForm {
                    value,
                    composing,
                    title: Rc::new(move || tr(title)),
                    confirm_label: Rc::new(move || tr(MessageId::NavigatorSave)),
                    dismiss_label: Rc::new(move || {
                        tr(if busy.get() {
                            MessageId::NoticeDismiss
                        } else {
                            MessageId::NavigatorCancel
                        })
                    }),
                    check_label: Rc::new(move || tr(MessageId::NavigatorRenameCheckResult)),
                    editable: computed(move || !busy.get() && available.get()),
                    confirmable: computed(move || {
                        !composing.get() && !busy.get() && valid.get() && available.get()
                    }),
                    cancellable: computed(move || !composing.get()),
                    check_visible: computed(move || matches!(phase.get(), Some(Phase::Unknown(_)))),
                    check_enabled: computed(move || !composing.get()),
                    current: Rc::new(move || guarded.name_is_current(&token)),
                    changed: Rc::new(move |text| {
                        batch(|| {
                            if value.get_untracked() != text {
                                submitted_invalid_name.set(false);
                            }
                            value.set(text);
                            if matches!(phase.get_untracked(), Some(Phase::Failed(_))) {
                                phase.set(None);
                            }
                        });
                    }),
                    confirm: Rc::new(move || {
                        if composing.get_untracked()
                            || busy.get_untracked()
                            || !available.get_untracked()
                        {
                            return;
                        }
                        if valid.get_untracked() {
                            enter.confirm_name();
                        } else {
                            submitted_invalid_name.set(true);
                        }
                    }),
                    dismiss: Rc::new(move || cancel.cancel_name()),
                    check: Rc::new(move || check.check_name()),
                    status: Rc::new(move || {
                        let (message, role) = match phase.get() {
                            Some(Phase::Pending) => {
                                (MessageId::NavigatorRenamePending, ColorRole::Muted)
                            }
                            Some(Phase::Unknown(_)) => {
                                (MessageId::NavigatorRenameUnknown, ColorRole::Warning)
                            }
                            _ if !available.get() => {
                                (MessageId::NavigatorRenameUnavailable, ColorRole::Muted)
                            }
                            Some(Phase::Failed(_)) => {
                                (MessageId::NavigatorRenameFailed, ColorRole::Danger)
                            }
                            _ if submitted_invalid_name.get() && !composing.get() => {
                                let message = match validation.get() {
                                    Ok(()) => return (String::new(), ColorRole::Muted),
                                    Err(NameError::Duplicate) => {
                                        MessageId::NavigatorRenameDuplicate
                                    }
                                    Err(NameError::Unavailable) => {
                                        MessageId::NavigatorRenameUnavailable
                                    }
                                    Err(NameError::Invalid) => {
                                        let value = value.get();
                                        let name = value.trim();
                                        if name.is_empty() {
                                            MessageId::NavigatorRenameEmpty
                                        } else if name.chars().any(char::is_control) {
                                            MessageId::NavigatorRenameInvalid
                                        } else {
                                            MessageId::NavigatorRenameTooLong
                                        }
                                    }
                                };
                                (message, ColorRole::Danger)
                            }
                            _ => return (String::new(), ColorRole::Muted),
                        };
                        (tr(message), role)
                    }),
                },
                move || tr(MessageId::NavigatorRenameNewName),
            )
            .into_element()
        },
    )
}
