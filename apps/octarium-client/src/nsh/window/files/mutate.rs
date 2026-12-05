//! Window-owned rename and delete custody for captured workspace file-tree entries.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_domain::workspace::WorkspaceFileId;
use octarium_i18n::message::UiText;
pub(crate) use octarium_ui_files::view::files::form::FileMutation;
use octarium_ui_files::{
    FilesTreePath, TreeProjectionKey, TreeProjectionKind,
    browser::FilesScope,
    mutate::MutationTarget,
    view::files::{ResourceError, ResourceMutators, ResourceTarget, form::PendingMutation},
};

use super::super::*;

impl ViewState {
    pub(crate) fn file_mutation_visible(&self) -> bool {
        self.file_mutation.with(Option::is_some)
    }

    pub(crate) fn files_mutate_callbacks(&self) -> ResourceMutators {
        let renaming = self.clone();
        let deleting = self.clone();
        ResourceMutators {
            rename: Rc::new(move |target, trigger| renaming.begin_file_rename(target, trigger)),
            delete: Rc::new(move |target, trigger| deleting.begin_file_delete(target, trigger)),
        }
    }

    pub(crate) fn file_mutation_is_current(&self, token: &Rc<()>) -> bool {
        self.file_mutation
            .with_untracked(|m| m.as_ref().is_some_and(|m| Rc::ptr_eq(m.token(), token)))
    }

    pub(crate) fn begin_file_rename(
        &self,
        target: ResourceTarget,
        trigger: ElementRef,
    ) -> Result<(), UiText> {
        let target = self.admit_tree_mutation(&target)?;
        batch(|| {
            self.dismiss_file_name();
            let next = self.file_mutation_fields.open_rename(
                target,
                None,
                Rc::new(move || trigger.focus()),
            );
            self.file_mutation.set(Some(next));
        });
        Ok(())
    }

    pub(crate) fn begin_tab_file_rename(
        &self,
        scope: FilesScope,
        file: WorkspaceFileId,
        trigger: ElementRef,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<(), UiText> {
        let stale = || octarium_ui_files::view::files::ResourceError::Stale.message();
        if !guard() {
            return Err(stale());
        }
        let path = FilesTreePath::Entry(file);
        let target = ResourceTarget {
            scope,
            key: TreeProjectionKey::Node(path.clone()),
            path,
            kind: TreeProjectionKind::File,
            is_symlink: false,
        };
        let target = self.admit_tree_mutation(&target)?;
        batch(|| {
            self.dismiss_file_name();
            let form = self.file_mutation_fields.open_rename(
                target,
                Some(guard),
                Rc::new(move || trigger.focus()),
            );
            self.file_mutation.set(Some(form));
        });
        Ok(())
    }

    pub(crate) fn begin_file_delete(
        &self,
        target: ResourceTarget,
        trigger: ElementRef,
    ) -> Result<(), UiText> {
        let target = self.admit_tree_mutation(&target)?;
        batch(|| {
            self.dismiss_file_name();
            let next = self
                .file_mutation_fields
                .open_delete(target, Rc::new(move || trigger.focus()));
            self.file_mutation.set(Some(next));
        });
        Ok(())
    }

    fn admit_tree_mutation(&self, target: &ResourceTarget) -> Result<MutationTarget, UiText> {
        if self.navigation_blocked() {
            return Err(octarium_ui_files::view::files::ResourceError::FinishComposing.message());
        }
        if self
            .file_mutation
            .with_untracked(|m| m.as_ref().is_some_and(FileMutation::is_pending))
        {
            return Err(octarium_ui_files::view::files::ResourceError::Stale.message());
        }
        if !self.file_mutation_scope_current(&target.scope) {
            return Err(ResourceError::Stale.message());
        }
        target.mutation_target()
    }

    fn file_mutation_scope_current(&self, scope: &FilesScope) -> bool {
        self.model.with_untracked(|model| {
            model.connected
                && model.request == scope.request
                && model.selected.as_ref() == Some(&scope.workspace)
                && model.files.scope.as_ref() == Some(scope)
        })
    }

    pub(crate) fn dismiss_file_mutation(&self) {
        let Some(current) = self.file_mutation.with_untracked(|m| m.clone()) else {
            return;
        };
        if let Some(restore_focus) = current.dismissal() {
            self.file_mutation.set(None);
            restore_focus();
        }
    }

    pub(crate) fn confirm_file_rename(&self, original: &Rc<()>) {
        if self.owner.is_live()
            && let Some(form) = self.file_mutation.get_untracked()
            && let Some(pending) =
                form.confirm_rename(original, self.file_mutation_fields, |scope| {
                    self.file_mutation_scope_current(scope)
                })
        {
            self.start_tree_mutation(pending);
        }
    }

    pub(crate) fn confirm_file_delete(&self, original: &Rc<()>) {
        if self.owner.is_live()
            && let Some(form) = self.file_mutation.get_untracked()
            && let Some(pending) =
                form.confirm_delete(original, self.file_mutation_fields, |scope| {
                    self.file_mutation_scope_current(scope)
                })
        {
            self.start_tree_mutation(pending);
        }
    }

    fn start_tree_mutation(&self, pending: PendingMutation) {
        let PendingMutation {
            token,
            target,
            restore_focus,
            operation,
        } = pending;
        use octarium_domain::files::FileOperationError;

        let started = self
            .connection
            .as_ref()
            .ok_or(FileOperationError::Denied)
            .and_then(|connection| {
                let service = self
                    .model
                    .with_untracked(|model| model.service.clone())
                    .ok_or(FileOperationError::Denied)?;
                connection.start_file_mutation(target, &service, operation)
            });
        let completion = match started {
            Ok(completion) => completion,
            Err(error) => {
                self.finish_tree_mutation(token, restore_focus, Err(error));
                return;
            }
        };
        let state = self.clone();
        self.owner.run(|| {
            spawn(async move {
                let result = completion.await.unwrap_or_else(|error| {
                    Err(FileOperationError::WriteFailed(error.to_string()))
                });
                state.finish_tree_mutation(token, restore_focus, result);
            })
        });
    }

    fn finish_tree_mutation(
        &self,
        token: Rc<()>,
        restore_focus: Rc<dyn Fn()>,
        result: Result<(), octarium_domain::files::FileOperationError>,
    ) {
        let current = self
            .file_mutation
            .try_get()
            .flatten()
            .map(|form| form.token().clone());
        let dismiss = self.file_mutation_fields.finish(
            current.as_ref(),
            &token,
            result.as_ref().err().map(ToString::to_string),
        );
        if dismiss && self.file_mutation_is_current(&token) {
            let _ = self.file_mutation.try_set(None);
            restore_focus();
        }
    }
}
