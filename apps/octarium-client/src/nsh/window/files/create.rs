//! Shell arbitration, focus and runtime adapter for the Files controller.
use octarium_api::{BackendError, ErrorCode, ServiceId};
#[cfg(test)]
use octarium_ui_files::TreeProjectionKey;
use octarium_ui_files::{
    create::{CreateController, Preparation, PreparationSnapshot},
    view::files::{CreateTarget, FileCreateKind},
};

use super::super::*;
use crate::runtime::files::create::{Capture, RootTicket};

impl Preparation for RootTicket {
    fn progress(&self) -> Result<Option<PreparationSnapshot>, BackendError> {
        RootTicket::progress(self).map(|progress| {
            progress.map(|p| PreparationSnapshot {
                phase: p.phase,
                has_authority: p.authority.is_some(),
                ready_until: p.ready_until,
                error: p.error,
                execution: p.execution.map(|t| t.progress()),
            })
        })
    }

    fn confirm(&self, name: String, kind: FileCreateKind) -> Result<(), BackendError> {
        self.confirm_kind(name, kind)
    }

    fn withdraw(&self) {
        RootTicket::withdraw(self);
    }
}

impl ViewState {
    pub(crate) fn file_name_visible(&self) -> bool {
        self.file_creation
            .active()
            .with(|f| f.as_ref().is_some_and(|f| f.visible.get()))
    }
    fn file_target_current(&self, service: &ServiceId, target: &CreateTarget) -> bool {
        self.model.with(|m| {
            m.connected
                && !m.files_composing
                && m.request == target.scope.request
                && m.selected.as_ref() == Some(&target.scope.workspace)
                && m.service.as_ref() == Some(service)
                && m.files.scope.as_ref() == Some(&target.scope)
                && (target.create_kind == FileCreateKind::File || m.files.can_create_directory)
                && m.files
                    .tree
                    .as_ref()
                    .is_some_and(|root| target.matches(root))
        })
    }
    /// Compatibility root seam for internal fixtures.
    #[cfg(test)]
    pub(crate) fn prepare_file_name(
        &self,
        capture: Capture,
        key: TreeProjectionKey,
        trigger: ElementRef,
    ) -> Result<(), BackendError> {
        let target = CreateTarget {
            scope: capture.scope.clone(),
            key,
            path: octarium_ui_files::FilesTreePath::Root,
            kind: octarium_ui_files::TreeProjectionKind::Directory,
            create_kind: FileCreateKind::File,
        };
        self.prepare_file_target(capture, target, trigger)
    }
    pub(crate) fn files_create_callback(&self) -> octarium_ui_files::view::files::Create {
        let state = self.clone();
        Rc::new(move |target, trigger| {
            let service = state
                .model
                .with_untracked(|m| m.service.clone())
                .ok_or_else(|| {
                    octarium_i18n::message::UiText::verbatim("The workspace service is unavailable")
                })?;
            let capture = Capture {
                scope: target.scope.clone(),
                service,
            };
            state
                .prepare_file_target(capture, target, trigger)
                .map_err(|error| octarium_i18n::message::UiText::verbatim(error.to_string()))
        })
    }
    fn prepare_file_target(
        &self,
        capture: Capture,
        target: CreateTarget,
        trigger: ElementRef,
    ) -> Result<(), BackendError> {
        if self.navigation_blocked()
            || self.close_confirmation_open()
            || self.naming.with(|n| n.is_some())
            || capture.scope != target.scope
            || !self.file_target_current(&capture.service, &target)
        {
            return Err(BackendError::new(
                ErrorCode::StaleRevision,
                "The captured file target is unavailable",
            ));
        }
        let connection = self.connection.as_ref().ok_or_else(|| {
            BackendError::new(ErrorCode::WorkerFailed, "The connection is unavailable")
        })?;
        let (parent, key) = self
            .model
            .with_untracked(|m| CreateController::resolve_parent(&target, m.files.tree.as_ref()))?;
        let service = capture.service.clone();
        self.file_creation.start(
            service,
            target,
            key,
            Rc::new(move || {
                trigger.focus();
            }),
            || {
                let ticket = connection.prepare_file_directory(capture, parent)?;
                self.dismiss_file_mutation();
                Ok(Rc::new(ticket))
            },
        )
    }

    pub(crate) fn file_name_is_current(&self, token: &Rc<()>) -> bool {
        self.file_creation.is_current(token)
    }

    pub(crate) fn submit_inline_file_name(&self) {
        self.file_creation
            .submit(self.navigation_blocked(), |service, target| {
                self.file_target_current(service, target)
            });
    }

    pub(crate) fn dismiss_file_name(&self) {
        self.file_creation.dismiss(|service, target| {
            self.file_target_current(service, target)
                && !self.close_confirmation_open()
                && !self.navigation_blocked()
        });
    }

    pub(crate) fn resume_file_name(&self) -> bool {
        self.file_creation.resume(
            || {
                !self.navigation_blocked()
                    && !self.close_confirmation_open()
                    && !self
                        .naming
                        .with(|n| n.as_ref().is_some_and(|n| n.visible.get()))
            },
            |service, target| self.file_target_current(service, target),
        )
    }

    pub(crate) fn check_file_receipt(&self) {
        self.file_creation.inspect(
            || self.navigation_blocked(),
            |intent| {
                let connection = self.connection.as_ref().ok_or_else(|| {
                    BackendError::new(ErrorCode::WorkerFailed, "The connection is unavailable")
                })?;
                let ticket = connection.inspect_file_create(intent)?;
                Ok(Box::new(move || ticket.progress()))
            },
        );
    }

    pub(in crate::nsh::window) fn poll_file_name(&self) {
        self.file_creation.tick(
            || self.navigation_blocked(),
            |service, target| self.file_target_current(service, target),
            |scope| {
                self.model.with_untracked(|m| {
                    m.connected
                        && m.request == scope.request
                        && m.selected.as_ref() == Some(&scope.workspace)
                        && m.files.scope.as_ref() == Some(scope)
                })
            },
            |intent| {
                if let Some(connection) = &self.connection {
                    let _ = connection.files(intent);
                }
            },
        );
    }
}
