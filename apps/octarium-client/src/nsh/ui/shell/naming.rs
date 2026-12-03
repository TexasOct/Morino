//! Window placement for the shared naming dialog.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_i18n::message::MessageId;
use octarium_ui_surface::naming::{NamingForm, naming_dialog};
use octarium_ui_theme::style::ColorRole;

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
            let available = computed(move || model.with(|m| current_target.current(m)));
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

pub(crate) fn inline_file_create(
    state: ViewState,
    copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> octarium_ui_files::view::files::InlineCreate {
    octarium_ui_files::view::files::InlineCreate(Rc::new(move |anchor| {
        use octarium_ui_files::{FilesTreePath, TreeProjectionKey};
        let files = state.file_creation.active();
        let create_state = state.clone();
        let model = state.model;
        let depth = anchor.as_ref().map_or(0, |(_, _, depth)| *depth);
        each(
            move || {
                files.with(|f| {
                    f.as_ref()
                        .filter(|f| {
                            if !f.visible.get() {
                                return false;
                            }
                            let (scope, key) = f.anchor();
                            if let Some((row_scope, row_key, _)) = &anchor {
                                return scope == row_scope && key == row_key;
                            }
                            // Root and retained results with no visible parent have a
                            // home above the tree rather than disappearing.
                            model.with(|m| {
                                fn contains(
                                    item: &octarium_ui_files::TreeProjectionItem,
                                    key: &TreeProjectionKey,
                                ) -> bool {
                                    &item.key == key
                                        || (item.expanded
                                            && item.children.iter().any(|c| contains(c, key)))
                                }
                                *key == TreeProjectionKey::Node(FilesTreePath::Root)
                                    || m.files.scope.as_ref() != Some(scope)
                                    || m.files.tree.as_ref().is_none_or(|root| {
                                        !root.children.iter().any(|item| contains(item, key))
                                    })
                            })
                        })
                        .map(|f| f.token.clone())
                        .into_iter()
                        .collect::<Vec<_>>()
                })
            },
            Rc::as_ptr,
            move |_, _| {
                let Some(file) = files.get_untracked() else {
                    return view().into_element();
                };
                file_form(create_state.clone(), file, depth, copy).into_element()
            },
        )
        .into_element()
    }))
}

fn file_form(
    state: ViewState,
    file: octarium_ui_files::create::Naming,
    depth: usize,
    copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    use octarium_ui_files::view::files::form::{CreateForm, FormActions, NameFields, create_form};
    let token = file.token.clone();
    let guard = state.clone();
    let confirm = state.clone();
    let cancel = state.clone();
    create_form(
        CreateForm {
            name: NameFields {
                value: file.value,
                composing: file.composing,
            },
            kind: file.kind(),
            editable: file.editable(),
            check_visible: file.check_visible(),
            check_enabled: file.check_enabled(),
            check: Rc::new(move || state.check_file_receipt()),
            status: Rc::new(move || file.status(copy)),
            actions: FormActions {
                current: Rc::new(move || guard.file_name_is_current(&token)),
                confirm: Rc::new(move || confirm.submit_inline_file_name()),
                dismiss: Rc::new(move || cancel.dismiss_file_name()),
            },
        },
        depth,
        copy,
    )
}

pub(crate) fn inline_file_rename(
    state: ViewState,
    copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> octarium_ui_files::view::files::InlineRename {
    use crate::nsh::window::files::mutate::FileMutation;

    let active_signal = state.file_mutation;
    let active = Rc::new(
        move |scope: &octarium_ui_files::browser::FilesScope,
              key: &octarium_ui_files::TreeProjectionKey| {
            active_signal.with(|mutation| {
                matches!(
                    mutation.as_ref(),
                    Some(FileMutation::Rename {
                        scope: target_scope,
                        key: target_key,
                        tab_guard: None,
                        ..
                    }) if target_scope == scope && target_key == key
                )
            })
        },
    );
    let slot_state = state;
    let slot = Rc::new(
        move |scope: octarium_ui_files::browser::FilesScope,
              key: octarium_ui_files::TreeProjectionKey,
              depth: usize| {
            let current = slot_state.file_mutation;
            let form_state = slot_state.clone();
            each(
                move || {
                    current.with(|mutation| match mutation.as_ref() {
                        Some(FileMutation::Rename {
                            token,
                            scope: target_scope,
                            key: target_key,
                            tab_guard: None,
                            ..
                        }) if target_scope == &scope && target_key == &key => {
                            vec![token.clone()]
                        }
                        _ => Vec::new(),
                    })
                },
                Rc::as_ptr,
                move |_, _| {
                    let Some(mutation) = current.get_untracked() else {
                        return view().into_element();
                    };
                    file_rename_form(form_state.clone(), mutation, Some(depth), copy)
                },
            )
            .into_element()
        },
    );
    octarium_ui_files::view::files::InlineRename { active, slot }
}

fn file_rename_form(
    state: ViewState,
    mutation: crate::nsh::window::files::mutate::FileMutation,
    depth: Option<usize>,
    copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> AnyElement {
    use crate::nsh::window::files::mutate::FileMutation;
    let FileMutation::Rename {
        token,
        is_directory,
        current_name,
        value,
        composing,
        pending,
        error,
        ..
    } = mutation
    else {
        return view().into_element();
    };
    use octarium_ui_files::view::files::form::{
        FormActions, MutationFields, NameFields, RenameForm, rename_form,
    };
    let current_token = token.clone();
    let guard = state.clone();
    let confirm = state.clone();
    rename_form(
        RenameForm {
            fields: MutationFields {
                name: NameFields { value, composing },
                pending,
                error,
            },
            current_name,
            is_directory,
            actions: FormActions {
                current: Rc::new(move || guard.file_mutation_is_current(&current_token)),
                confirm: Rc::new(move || confirm.confirm_file_rename(&token)),
                dismiss: Rc::new(move || state.dismiss_file_mutation()),
            },
        },
        depth,
        copy,
    )
}

pub(crate) fn file_mutation_dialogs(
    state: ViewState,
    copy: ReadSignal<Rc<std::cell::RefCell<octarium_i18n::I18n>>>,
) -> impl IntoElement {
    use crate::nsh::window::files::mutate::FileMutation;

    let current = state.file_mutation;
    each(
        move || {
            current.with(|mutation| match mutation.as_ref() {
                Some(FileMutation::Delete { token, .. })
                | Some(FileMutation::Rename {
                    token,
                    tab_guard: Some(_),
                    ..
                }) => vec![token.clone()],
                _ => Vec::new(),
            })
        },
        Rc::as_ptr,
        move |_, _| {
            let mutation = current.get_untracked();
            if let Some(
                mutation @ FileMutation::Rename {
                    tab_guard: Some(_), ..
                },
            ) = mutation
            {
                return file_rename_form(state.clone(), mutation, None, copy);
            }
            let Some(FileMutation::Delete {
                token,
                entry_name,
                is_directory,
                pending,
                error,
                ..
            }) = mutation
            else {
                return view().into_element();
            };
            use octarium_ui_files::view::files::form::{DeleteForm, FormActions, delete_form};
            let guard = state.clone();
            let confirm = state.clone();
            let dismiss = state.clone();
            let confirm_token = token.clone();
            delete_form(
                DeleteForm {
                    entry_name,
                    is_directory,
                    pending,
                    error,
                    actions: FormActions {
                        current: Rc::new(move || guard.file_mutation_is_current(&token)),
                        confirm: Rc::new(move || confirm.confirm_file_delete(&confirm_token)),
                        dismiss: Rc::new(move || dismiss.dismiss_file_mutation()),
                    },
                },
                copy,
            )
        },
    )
}
