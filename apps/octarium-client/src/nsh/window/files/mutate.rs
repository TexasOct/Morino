//! Native focus and captured workspace facts for registered Files mutations.
use std::rc::Rc;

use nsh_core::prelude::*;
use octarium_domain::{files::FileOperationError, workspace::WorkspaceFileId};
use octarium_i18n::message::UiText;
pub(crate) use octarium_ui_files::view::files::form::FileMutation;
use octarium_ui_files::{
    browser::FilesScope,
    view::files::{
        ResourceMutators,
        form::{MutationConfirmation, MutationObservation, MutationStart},
    },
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
            rename: Rc::new(move |target, trigger| {
                renaming.open_file_mutation(MutationStart::RenameTree(target), trigger)
            }),
            delete: Rc::new(move |target, trigger| {
                deleting.open_file_mutation(MutationStart::Delete(target), trigger)
            }),
        }
    }

    pub(crate) fn file_mutation_is_current(&self, token: &Rc<()>) -> bool {
        self.file_mutation_registration.is_current(token)
    }

    pub(crate) fn begin_tab_file_rename(
        &self,
        scope: FilesScope,
        file: WorkspaceFileId,
        trigger: ElementRef,
        guard: Rc<dyn Fn() -> bool>,
    ) -> Result<(), UiText> {
        self.open_file_mutation(MutationStart::RenameTab { scope, file, guard }, trigger)
    }

    fn open_file_mutation(&self, action: MutationStart, trigger: ElementRef) -> Result<(), UiText> {
        self.file_mutation_registration.open(
            action,
            || self.navigation_blocked(),
            || self.mutation_observation(),
            || self.dismiss_file_name(),
            Rc::new(move || trigger.focus()),
        )
    }

    fn mutation_observation(&self) -> MutationObservation {
        self.model.with_untracked(|model| MutationObservation {
            connected: model.connected,
            request: model.request,
            workspace: model.selected.clone(),
            scope: model.files.scope.clone(),
        })
    }

    pub(crate) fn dismiss_file_mutation(&self) {
        self.file_mutation_registration.dismiss();
    }

    pub(crate) fn confirm_file_rename(&self, original: &Rc<()>) {
        self.confirm_file_mutation(MutationConfirmation::Rename, original);
    }

    pub(crate) fn confirm_file_delete(&self, original: &Rc<()>) {
        self.confirm_file_mutation(MutationConfirmation::Delete, original);
    }

    fn confirm_file_mutation(&self, kind: MutationConfirmation, original: &Rc<()>) {
        self.file_mutation_registration.confirm(
            kind,
            original,
            || self.mutation_observation(),
            |target, operation| {
                let connection = self.connection.as_ref().ok_or(FileOperationError::Denied)?;
                let service = self
                    .model
                    .with_untracked(|model| model.service.clone())
                    .ok_or(FileOperationError::Denied)?;
                let files = connection
                    .feature::<super::super::FilesHandle>()
                    .ok_or(FileOperationError::Denied)?;
                let owner = connection
                    .workspace_lane(&target.scope.workspace)
                    .ok_or(FileOperationError::Denied)?;
                files.start_mutation(owner, target, &service, operation)
            },
        );
    }
}
