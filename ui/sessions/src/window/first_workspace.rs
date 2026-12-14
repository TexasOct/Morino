//! Drive the first prompt through registration and the accepted workspace observation.
use std::time::Instant;

use octarium_api::{ServiceId, WorkspaceKey};
use octarium_domain::workspace::ProjectId;
use octarium_sync::PoisonExt;

use crate::{
    controller::creation::FirstSession,
    window::first_prompt::workspace::{self, Creation, RegistrationReceipt, WorkspaceOpen},
};

use super::SessionsWindowState;

pub enum WorkspaceOpening {
    Superseded,
    Opening,
    Observing,
}

pub type RegistrationCurrentFn = std::rc::Rc<dyn Fn(u64, &ServiceId) -> bool>;
pub type OpenRegisteredWorkspaceFn =
    std::rc::Rc<dyn Fn(u64, ServiceId, &WorkspaceKey, ProjectId) -> Result<u64, String>>;
pub type WorkspaceOpeningFn = std::rc::Rc<dyn Fn(u64, &WorkspaceKey) -> WorkspaceOpening>;

/// What first-send reads and asks of the window that hosts the Sessions pane.
///
/// Owned closures instead of a trait the window implements: the pane holds facts
/// and asks through them.
#[derive(Clone)]
pub struct FirstWorkspaceApi {
    pub registration_current: RegistrationCurrentFn,
    pub draft_page_active: std::rc::Rc<dyn Fn() -> bool>,
    pub navigation_blocked: std::rc::Rc<dyn Fn() -> bool>,
    pub open_registered_workspace: OpenRegisteredWorkspaceFn,
    pub workspace_opening: WorkspaceOpeningFn,
    pub submit_first_session: std::rc::Rc<dyn Fn(FirstSession) -> bool>,
    pub report_creation_error: std::rc::Rc<dyn Fn(String)>,
}

impl FirstWorkspaceApi {
    pub fn registration_current(&self, request: u64, service: &ServiceId) -> bool {
        (self.registration_current)(request, service)
    }

    pub fn draft_page_active(&self) -> bool {
        (self.draft_page_active)()
    }

    pub fn navigation_blocked(&self) -> bool {
        (self.navigation_blocked)()
    }

    pub fn open_registered_workspace(
        &self,
        request: u64,
        service: ServiceId,
        key: &WorkspaceKey,
        project: ProjectId,
    ) -> Result<u64, String> {
        (self.open_registered_workspace)(request, service, key, project)
    }

    pub fn workspace_opening(&self, request: u64, key: &WorkspaceKey) -> WorkspaceOpening {
        (self.workspace_opening)(request, key)
    }

    pub fn submit_first_session(&self, first: FirstSession) -> bool {
        (self.submit_first_session)(first)
    }

    pub fn report_creation_error(&self, error: String) {
        (self.report_creation_error)(error)
    }
}

impl SessionsWindowState {
    pub fn first_workspace_in_progress(&self) -> bool {
        self.workspace_creation.with(Option::is_some) || self.first_send.with(Option::is_some)
    }

    pub fn start_workspace_creation(
        &self,
        request: u64,
        service: ServiceId,
        receipt: RegistrationReceipt,
        first: FirstSession,
        animate_dock: bool,
        now: Instant,
    ) {
        self.start_first_send(first.receipt.clone(), animate_dock, now);
        self.workspace_creation.set(Some(Creation::Registering {
            request,
            service,
            receipt,
            first,
        }));
    }

    pub fn poll_workspace_creation(&self, host: &FirstWorkspaceApi) {
        match self.workspace_creation.get_untracked() {
            Some(Creation::Registering {
                request,
                service,
                receipt,
                first,
            }) => {
                if !host.registration_current(request, &service) {
                    self.workspace_creation.set(None);
                    *first.receipt.lock_or_recover() = Some(false);
                    return;
                }
                let Some(result) = receipt.lock_or_recover().take() else {
                    return;
                };
                self.workspace_creation.set(None);
                let result = result.and_then(|(key, project)| {
                    workspace::admit_registered_workspace(
                        host.draft_page_active(),
                        || self.first_send_owns_navigation(&first.receipt),
                        || host.navigation_blocked(),
                    )?;
                    let request =
                        host.open_registered_workspace(request, service, &key, project)?;
                    self.workspace_creation.set(Some(Creation::Opening {
                        request,
                        key,
                        first: first.clone(),
                    }));
                    Ok(())
                });
                if let Err(error) = result {
                    *first.receipt.lock_or_recover() = Some(false);
                    host.report_creation_error(error);
                }
            }
            Some(Creation::Opening {
                request,
                key,
                first,
            }) => {
                let phase = host.workspace_opening(request, &key);
                match workspace::after_selection(
                    !matches!(phase, WorkspaceOpening::Superseded),
                    matches!(phase, WorkspaceOpening::Opening),
                    matches!(phase, WorkspaceOpening::Observing),
                    || self.first_send_owns_navigation(&first.receipt),
                ) {
                    WorkspaceOpen::Abandon => {
                        self.workspace_creation.set(None);
                        *first.receipt.lock_or_recover() = Some(false);
                    }
                    WorkspaceOpen::Wait => {}
                    WorkspaceOpen::CreateSession => {
                        self.workspace_creation.set(None);
                        if !host.submit_first_session(first.clone()) {
                            *first.receipt.lock_or_recover() = Some(false);
                        }
                    }
                }
            }
            None => {}
        }
    }
}
