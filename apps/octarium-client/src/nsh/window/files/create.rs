//! Shell arbitration, focus and runtime adapter for the Files controller.
use octarium_api::{BackendError, ErrorCode, ServiceId};
#[cfg(test)]
use octarium_ui_files::TreeProjectionKey;
#[cfg(test)]
use octarium_ui_files::view::files::FileCreateKind;
use octarium_ui_files::{
    create::window::{Observation, Start, Tick},
    view::files::CreateTarget,
};

use super::super::*;
use octarium_ui_files::runtime::FileCreateCapture as Capture;

fn observation(model: &model::Model) -> Observation<'_> {
    Observation {
        connected: model.connected,
        composing: model.files_composing,
        request: model.request,
        workspace: model.selected.as_ref(),
        service: model.service.as_ref(),
        files: &model.files,
    }
}

impl ViewState {
    pub(crate) fn file_name_visible(&self) -> bool {
        self.file_creation
            .active()
            .with(|f| f.as_ref().is_some_and(|f| f.visible.get()))
    }
    fn file_target_current(&self, service: &ServiceId, target: &CreateTarget) -> bool {
        self.model
            .with(|model| (self.file_creation.accepts)(observation(model), service, target))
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
        let blocked = self.navigation_blocked()
            || self.close_confirmation_open()
            || self.naming.with(|n| n.is_some());
        let admitted = self.model.with_untracked(|model| {
            (self.file_creation.admit)(Start {
                scope: capture.scope.clone(),
                service: capture.service.clone(),
                target,
                blocked,
                observation: observation(model),
                connection_available: self.connection.is_some(),
            })
        })?;
        let files = self
            .connection
            .as_ref()
            .and_then(|connection| connection.feature::<super::super::FilesHandle>())
            .ok_or_else(|| {
                BackendError::new(ErrorCode::WorkerFailed, "The connection is unavailable")
            })?;
        (self.file_creation.start)(
            admitted,
            Rc::new(move || {
                trigger.focus();
            }),
            &mut |parent| {
                let ticket = files.prepare_file_directory(capture.clone(), parent)?;
                self.dismiss_file_mutation();
                Ok(ticket)
            },
        )
    }

    pub(crate) fn file_name_is_current(&self, token: &Rc<()>) -> bool {
        (self.file_creation.is_current)(token)
    }

    pub(crate) fn submit_inline_file_name(&self) {
        (self.file_creation.submit)(self.navigation_blocked(), &|service, target| {
            self.file_target_current(service, target)
        });
    }

    pub(crate) fn dismiss_file_name(&self) {
        (self.file_creation.dismiss)(&|service, target| {
            self.file_target_current(service, target)
                && !self.close_confirmation_open()
                && !self.navigation_blocked()
        });
    }

    pub(in crate::nsh::window) fn poll_file_name(&self) {
        (self.file_creation.tick)(Tick {
            blocked: &|| self.navigation_blocked(),
            current: &|service, target| self.file_target_current(service, target),
            can_restore_focus: &|| !self.navigation_blocked() && !self.close_confirmation_open(),
            scope_current: &|scope| {
                self.model.with_untracked(|m| {
                    m.connected
                        && m.request == scope.request
                        && m.selected.as_ref() == Some(&scope.workspace)
                        && m.files.scope.as_ref() == Some(scope)
                })
            },
            refresh: &|intent| {
                if let Some(files) = self
                    .connection
                    .as_ref()
                    .and_then(|connection| connection.feature::<super::super::FilesHandle>())
                {
                    let _ = files.submit(intent);
                }
            },
        });
    }
}
