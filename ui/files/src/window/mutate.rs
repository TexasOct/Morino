//! Native focus and captured workspace facts for registered Files mutations.

use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_i18n::message::UiText;

use super::{FilesWindowHost, FilesWindowState};
use crate::{
    browser::FilesScope,
    view::files::{
        ResourceMutators,
        form::{MutationConfirmation, MutationStart},
    },
};

impl FilesWindowState {
    pub fn mutation_visible(&self) -> bool {
        self.mutation.with(Option::is_some)
    }

    pub fn mutate_callbacks<H: FilesWindowHost + Clone + 'static>(
        &self,
        host: &H,
    ) -> ResourceMutators {
        let renaming_state = self.clone();
        let renaming_host = host.clone();
        let deleting_state = self.clone();
        let deleting_host = host.clone();
        ResourceMutators {
            rename: Rc::new(move |target, trigger| {
                renaming_state.open_mutation(
                    &renaming_host,
                    MutationStart::RenameTree(target),
                    trigger,
                )
            }),
            delete: Rc::new(move |target, trigger| {
                deleting_state.open_mutation(&deleting_host, MutationStart::Delete(target), trigger)
            }),
        }
    }

    pub fn mutation_is_current(&self, token: &Rc<()>) -> bool {
        self.mutation_registration.is_current(token)
    }

    pub fn begin_tab_rename<H: FilesWindowHost>(
        &self,
        host: &H,
        scope: FilesScope,
        file: WorkspaceFileId,
        trigger: ElementRef,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<(), UiText> {
        self.open_mutation(
            host,
            MutationStart::RenameTab { scope, file, guard },
            trigger,
        )
    }

    fn open_mutation<H: FilesWindowHost>(
        &self,
        host: &H,
        action: MutationStart,
        trigger: ElementRef,
    ) -> Result<(), UiText> {
        self.mutation_registration.open(
            action,
            || host.navigation_blocked(),
            || host.mutation_observation(),
            || self.dismiss_create_name(host),
            Rc::new(move || trigger.focus()),
        )
    }

    pub fn dismiss_mutation(&self) {
        self.mutation_registration.dismiss();
    }

    pub fn confirm_rename<H: FilesWindowHost>(&self, host: &H, original: &Rc<()>) {
        self.confirm_mutation(host, MutationConfirmation::Rename, original);
    }

    pub fn confirm_delete<H: FilesWindowHost>(&self, host: &H, original: &Rc<()>) {
        self.confirm_mutation(host, MutationConfirmation::Delete, original);
    }

    fn confirm_mutation<H: FilesWindowHost>(
        &self,
        host: &H,
        kind: MutationConfirmation,
        original: &Rc<()>,
    ) {
        self.mutation_registration.confirm(
            kind,
            original,
            || host.mutation_observation(),
            |target, operation| host.start_file_mutation(target, operation),
        );
    }

    /// Mount inline tree-row rename forms for matching non-tab file mutations.
    pub fn inline_rename<H: FilesWindowHost + Clone + 'static>(
        &self,
        host: &H,
        copy: crate::view::files::FileCopy,
    ) -> crate::view::files::InlineRename {
        let active_signal = self.mutation;
        let active = Rc::new(move |scope: &FilesScope, key: &crate::TreeProjectionKey| {
            active_signal.with(|mutation| {
                matches!(
                    mutation.as_ref(),
                    Some(crate::view::files::form::FileMutation::Rename {
                        target,
                        tab_guard: None,
                        ..
                    }) if &target.scope == scope && &target.key == key
                )
            })
        });
        let slot_state = self.clone();
        let slot_host = host.clone();
        let slot = Rc::new(
            move |scope: FilesScope, key: crate::TreeProjectionKey, depth: usize| {
                let current = slot_state.mutation;
                let form_state = slot_state.clone();
                let form_host = slot_host.clone();
                each(
                    move || {
                        current.with(|mutation| match mutation.as_ref() {
                            Some(crate::view::files::form::FileMutation::Rename {
                                token,
                                target,
                                tab_guard: None,
                                ..
                            }) if target.scope == scope && target.key == key => {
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
                        rename_form_view(&form_state, &form_host, mutation, Some(depth), copy)
                    },
                )
                .into_element()
            },
        );
        crate::view::files::InlineRename { active, slot }
    }

    /// Render overlay delete confirmations and tab-initiated file rename dialogs.
    pub fn mutation_dialogs<H: FilesWindowHost + Clone + 'static>(
        &self,
        host: &H,
        copy: crate::view::files::FileCopy,
    ) -> impl IntoElement {
        use crate::view::files::form::{DeleteForm, FileMutation, FormActions, delete_form};

        let current = self.mutation;
        let state = self.clone();
        let host = host.clone();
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
                    return rename_form_view(&state, &host, mutation, None, copy);
                }
                let Some(FileMutation::Delete {
                    token,
                    target,
                    pending,
                    error,
                    ..
                }) = mutation
                else {
                    return view().into_element();
                };
                let guard_state = state.clone();
                let confirm_state = state.clone();
                let confirm_host = host.clone();
                let dismiss_state = state.clone();
                let confirm_token = token.clone();
                delete_form(
                    DeleteForm {
                        entry_name: target.entry_name,
                        is_directory: target.is_directory,
                        pending,
                        error,
                        actions: FormActions {
                            current: Rc::new(move || guard_state.mutation_is_current(&token)),
                            confirm: Rc::new(move || {
                                confirm_state.confirm_delete(&confirm_host, &confirm_token)
                            }),
                            dismiss: Rc::new(move || dismiss_state.dismiss_mutation()),
                        },
                    },
                    copy,
                )
            },
        )
    }
}

fn rename_form_view<H: FilesWindowHost + Clone + 'static>(
    files_window: &FilesWindowState,
    host: &H,
    mutation: crate::view::files::form::FileMutation,
    depth: Option<usize>,
    copy: crate::view::files::FileCopy,
) -> AnyElement {
    use crate::view::files::form::{
        FileMutation, FormActions, MutationFields, NameFields, RenameForm, rename_form,
    };
    let FileMutation::Rename {
        token,
        target,
        value,
        composing,
        pending,
        error,
        ..
    } = mutation
    else {
        return view().into_element();
    };
    let current_token = token.clone();
    let guard_state = files_window.clone();
    let confirm_state = files_window.clone();
    let confirm_host = host.clone();
    let dismiss_state = files_window.clone();
    rename_form(
        RenameForm {
            fields: MutationFields {
                name: NameFields { value, composing },
                pending,
                error,
            },
            current_name: target.entry_name,
            is_directory: target.is_directory,
            actions: FormActions {
                current: Rc::new(move || guard_state.mutation_is_current(&current_token)),
                confirm: Rc::new(move || confirm_state.confirm_rename(&confirm_host, &token)),
                dismiss: Rc::new(move || dismiss_state.dismiss_mutation()),
            },
        },
        depth,
        copy,
    )
}
