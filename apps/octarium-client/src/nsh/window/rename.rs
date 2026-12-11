//! Window-owned naming interaction; effects and original receipts stay runtime-owned.
use super::*;
use crate::nsh::window::feature_states;

pub(crate) use octarium_ui_sessions::controller::naming::SessionCapture;
use octarium_ui_sessions::reading::row::SessionRow;
pub(crate) use octarium_ui_window::window::rename::RenamePhase as Phase;
pub(crate) use octarium_ui_workspace::runtime::rename::{
    NameError, ProjectCapture, WorkspaceCapture as Capture, validate_name, validate_registry_name,
};
use octarium_ui_workspace::runtime::rename::{Phase as WorkspaceRenamePhase, RenameTicket};

type RegistryTicket = RenameTicket<crate::ipc::RegistryCommandObservation>;

#[derive(Clone)]
pub(crate) enum Ticket {
    Registry(RegistryTicket),
    Session(octarium_ui_sessions::controller::naming::SessionTicket),
}

impl octarium_ui_window::window::rename::Receipt for Ticket {
    fn phase(&self) -> Phase {
        match self {
            Self::Registry(ticket) => match ticket.phase() {
                WorkspaceRenamePhase::Pending => Phase::Pending,
                WorkspaceRenamePhase::Completed => Phase::Completed,
                WorkspaceRenamePhase::Failed(reason) => Phase::Failed(reason),
                WorkspaceRenamePhase::Unknown(reason) => Phase::Unknown(reason),
            },
            Self::Session(ticket) => ticket.phase(),
        }
    }

    fn check(&self) -> Result<(), String> {
        match self {
            Self::Registry(ticket) => {
                crate::async_runtime::spawn(ticket.check_future()?);
                Ok(())
            }
            Self::Session(ticket) => ticket.check(),
        }
    }
}

#[derive(Clone)]
pub(crate) enum Target {
    Project(ProjectCapture),
    Workspace(Capture),
    Session(SessionCapture),
}
impl Target {
    pub(crate) fn validate(&self, model: &Model, value: &str) -> Result<(), NameError> {
        match self {
            Self::Project(_) => validate_registry_name(value),
            Self::Workspace(capture) => validate_name(&model.workspaces, &capture.workspace, value),
            Self::Session(_) => octarium_ui_sessions::window::tab::validate_session_title(value)
                .map_err(|_| NameError::Invalid),
        }
    }
    pub(crate) fn current(&self, model: &Model, rows: &[SessionRow]) -> bool {
        match self {
            Self::Project(capture) => project_current(capture, model),
            Self::Session(capture) => session_current(capture, model, rows),
            Self::Workspace(capture) => capture.current(
                model.matches_registry(capture.request, &capture.service),
                &model.workspaces,
            ),
        }
    }
}

fn project_current(capture: &ProjectCapture, model: &Model) -> bool {
    capture.current(
        model.matches_registry(capture.request, &capture.service),
        &model.projects,
    )
}

fn session_current(capture: &SessionCapture, model: &Model, rows: &[SessionRow]) -> bool {
    capture.current(model.request, model.observed_scope(), rows)
}

pub(super) type Fields = octarium_ui_window::window::rename::Fields<Ticket>;
pub(crate) type Naming = octarium_ui_window::window::rename::Form<Target, Ticket>;

impl ViewState {
    pub(crate) fn can_rename_workspace(
        &self,
        request: u64,
        service: &Option<octarium_api::ServiceId>,
        key: &octarium_api::WorkspaceKey,
    ) -> bool {
        !self.navigation_blocked()
            && !self.close_confirmation_open()
            && self.naming.with(|n| n.is_none())
            && !self.file_name_visible()
            && self.connection.is_some()
            && self.model.with(|model| {
                service
                    .as_ref()
                    .is_some_and(|service| model.matches_registry(request, service))
                    && model
                        .workspaces
                        .iter()
                        .filter(|row| &row.key == key)
                        .count()
                        == 1
                    && model
                        .workspaces
                        .iter()
                        .any(|row| &row.key == key && row.naming.is_some())
            })
    }

    pub(crate) fn rename_workspace(
        &self,
        request: u64,
        service: Option<octarium_api::ServiceId>,
        key: octarium_api::WorkspaceKey,
        trigger: ElementRef,
    ) {
        if !self.can_rename_workspace(request, &service, &key) {
            return;
        }
        let Some((capture, value)) = self.model.with_untracked(|model| {
            let row = model.workspaces.iter().find(|row| row.key == key)?;
            Some((
                Capture {
                    request,
                    service: service.clone()?,
                    workspace: key.clone(),
                    naming: row.naming.clone()?,
                },
                row.title.clone(),
            ))
        }) else {
            return;
        };
        self.naming.set(Some(self.naming_fields.open(
            Target::Workspace(capture),
            value,
            trigger,
        )));
    }

    pub(crate) fn name_is_current(&self, token: &Rc<()>) -> bool {
        self.naming
            .with_untracked(|naming| naming.as_ref().is_some_and(|form| form.is_current(token)))
    }

    pub(crate) fn confirm_name(&self) {
        let Some(naming) = self.naming.get_untracked() else {
            return;
        };
        naming.confirm(
            || self.navigation_blocked(),
            |capture, name| {
                if let Err(error) = self
                    .model
                    .with_untracked(|model| capture.validate(model, &name))
                {
                    return Some(Err(error.to_string()));
                }
                let rows = feature_states()
                    .sessions_store()
                    .map(octarium_ui_sessions::store::rows)
                    .unwrap_or_default();
                if !self
                    .model
                    .with_untracked(|model| capture.current(model, &rows))
                {
                    return Some(Err(
                        "The captured target changed; cancel and reopen Rename".into()
                    ));
                }
                let connection = self.connection.as_ref()?;
                let ticket = match capture.clone() {
                    Target::Project(capture) => connection
                        .feature::<WorkspaceHandle>()
                        .ok_or_else(|| "Workspace owner is unavailable".to_owned())
                        .and_then(|ws| ws.rename_project(capture, name))
                        .map(Ticket::Registry),
                    Target::Workspace(capture) => connection
                        .feature::<WorkspaceHandle>()
                        .ok_or_else(|| "Workspace owner is unavailable".to_owned())
                        .and_then(|ws| ws.rename_workspace(capture, name))
                        .map(Ticket::Registry),
                    Target::Session(capture) => connection
                        .feature::<SessionsHandle>()
                        .ok_or_else(|| "Session owner is unavailable".to_owned())
                        .and_then(|sessions| sessions.rename_session(capture, name))
                        .map(Ticket::Session),
                };
                Some(ticket)
            },
        );
    }

    pub(crate) fn cancel_name(&self) {
        if let Some(naming) = self.naming.get_untracked() {
            naming.dismiss(self.naming, || !self.close_confirmation_open());
        }
    }

    pub(crate) fn can_resume_name(&self) -> bool {
        !self.navigation_blocked() && !self.resume_name_unavailable()
    }

    pub(crate) fn resume_name_unavailable(&self) -> bool {
        self.close_confirmation_open() || self.file_name_visible()
    }

    pub(crate) fn resume_name(&self) -> bool {
        let Some(naming) = self.naming.get_untracked() else {
            return false;
        };
        naming.resume(self.naming, self.can_resume_name());
        true
    }

    pub(crate) fn check_name(&self) {
        if let Some(naming) = self.naming.get_untracked() {
            naming.check();
        }
    }

    pub(super) fn poll_name(&self) {
        if let Some(naming) = self.naming.get_untracked() {
            naming.poll(self.naming, || !self.close_confirmation_open());
        }
    }
}

impl ViewState {
    pub(crate) fn project_rename_capture(
        &self,
        request: u64,
        service: Option<octarium_api::ServiceId>,
        project: &octarium_domain::workspace::ProjectId,
        title: &str,
    ) -> Option<ProjectCapture> {
        if !self.can_resume_name() || self.naming.with(|n| n.is_some()) || self.connection.is_none()
        {
            return None;
        }
        let service = service?;
        self.model.with(|model| {
            let row = model.projects.iter().find(|row| &row.id == project)?;
            let capture = ProjectCapture {
                request,
                service,
                project: project.clone(),
                title: title.into(),
                version: row.version.clone()?,
            };
            project_current(&capture, model).then_some(capture)
        })
    }

    pub(crate) fn rename_project(&self, capture: ProjectCapture, trigger: ElementRef) {
        self.naming.set(Some(self.naming_fields.open(
            Target::Project(capture.clone()),
            capture.title,
            trigger,
        )));
    }

    pub(crate) fn can_rename_session(&self, capture: &SessionCapture) -> bool {
        !self.navigation_blocked()
            && !self.close_confirmation_open()
            && self.naming.with(|n| n.is_none())
            && !self.file_name_visible()
            && self.connection.is_some()
            && {
                let rows = feature_states()
                    .sessions_store()
                    .map(octarium_ui_sessions::store::rows)
                    .unwrap_or_default();
                self.model
                    .with(|model| session_current(capture, model, &rows))
            }
    }

    pub(crate) fn rename_session(&self, capture: SessionCapture, trigger: ElementRef) {
        if !self.can_rename_session(&capture) {
            return;
        }
        let value = feature_states().sessions_store().and_then(|signal| {
            signal.with_untracked(|store| store.row(&capture.session).map(|row| row.title.clone()))
        });
        if let Some(value) = value {
            self.naming.set(Some(self.naming_fields.open(
                Target::Session(capture),
                value,
                trigger,
            )));
        }
    }
}
