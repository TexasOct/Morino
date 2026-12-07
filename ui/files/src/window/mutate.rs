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
}
