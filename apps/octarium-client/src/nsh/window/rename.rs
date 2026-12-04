//! Window-owned naming interaction; effects and original receipts stay runtime-owned.
use super::*;
use crate::runtime::rename::Ticket as RegistryTicket;
pub(crate) use crate::runtime::rename::{
    Capture, NameError, Phase, ProjectCapture, SessionCapture, validate_name,
    validate_registry_name,
};

#[derive(Clone)]
enum Ticket {
    Registry(RegistryTicket),
    Session(octarium_ui_sessions::controller::naming::SessionTicket),
}

impl Ticket {
    fn phase(&self) -> Phase {
        match self {
            Self::Registry(ticket) => ticket.phase(),
            Self::Session(ticket) => ticket.phase(),
        }
    }

    fn check(&self) -> Result<(), String> {
        match self {
            Self::Registry(ticket) => ticket.check(),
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
    pub(crate) fn validate(
        &self,
        model: &Model,
        value: &str,
    ) -> Result<(), crate::runtime::rename::NameError> {
        match self {
            Self::Project(_) => validate_registry_name(value),
            Self::Workspace(capture) => validate_name(&model.workspaces, &capture.workspace, value),
            Self::Session(_) => octarium_ui_sessions::tab::validate_session_title(value)
                .map_err(|_| crate::runtime::rename::NameError::Invalid),
        }
    }
    pub(crate) fn current(&self, model: &Model) -> bool {
        match self {
            Self::Project(capture) => project_current(capture, model),
            Self::Session(capture) => session_current(capture, model),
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

fn session_current(capture: &SessionCapture, model: &Model) -> bool {
    capture.current(model.request, model.observed_scope(), &model.sessions)
}

/// Bounded window-owned state: a transient menu must never own the form's signals.
#[derive(Clone, Copy)]
pub(super) struct Fields {
    value: Signal<String>,
    composing: Signal<bool>,
    visible: Signal<bool>,
    phase: Signal<Option<Phase>>,
    ticket: Signal<Option<Ticket>>,
}
impl Fields {
    pub(super) fn new() -> Self {
        Self {
            value: signal(String::new()),
            composing: signal(false),
            visible: signal(false),
            phase: signal(None),
            ticket: signal_with(None, SignalEquals::Never),
        }
    }
    fn open(self, capture: Target, value: String, trigger: ElementRef) -> Naming {
        self.value.set(value);
        self.composing.set(false);
        self.visible.set(true);
        self.phase.set(None);
        self.ticket.set(None);
        Naming {
            capture,
            value: self.value,
            composing: self.composing,
            visible: self.visible,
            phase: self.phase,
            ticket: self.ticket,
            trigger,
            token: Rc::new(()),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Naming {
    pub(crate) token: Rc<()>,
    pub(crate) capture: Target,
    pub(crate) value: Signal<String>,
    pub(crate) composing: Signal<bool>,
    pub(crate) visible: Signal<bool>,
    pub(crate) phase: Signal<Option<Phase>>,
    ticket: Signal<Option<Ticket>>,
    trigger: ElementRef,
}

impl ViewState {
    pub(crate) fn close_confirmation_open(&self) -> bool {
        self.window_close.with(|request| request.is_some())
            || self.close_decisions.with(|ids| {
                self.closes
                    .with(|q| q.unavailable || q.foreground(ids).is_some())
            })
            || self
                .terminal_projection
                .with(|p| p.values().any(|p| p.actions.confirmation_open.get()))
    }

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

    /// Retaining an original does not authorize a dismissed UI's callbacks.
    pub(crate) fn name_is_current(&self, token: &Rc<()>) -> bool {
        self.naming.with_untracked(|n| {
            n.as_ref()
                .is_some_and(|n| n.visible.get_untracked() && Rc::ptr_eq(&n.token, token))
        })
    }

    pub(crate) fn confirm_name(&self) {
        let Some(naming) = self.naming.get_untracked() else {
            return;
        };
        if !naming.visible.get_untracked()
            || naming.composing.get_untracked()
            || self.navigation_blocked()
            || matches!(
                naming.phase.get_untracked(),
                Some(Phase::Pending | Phase::Unknown(_) | Phase::Completed)
            )
        {
            return;
        }
        let name = naming.value.get_untracked().trim().to_owned();
        if let Err(error) = self
            .model
            .with_untracked(|model| naming.capture.validate(model, &name))
        {
            naming.phase.set(Some(Phase::Failed(error.to_string())));
            return;
        }
        // Revalidate the capture, not current selection; worker repeats the fence.
        let current = self
            .model
            .with_untracked(|model| naming.capture.current(model));
        if !current {
            naming.phase.set(Some(Phase::Failed(
                "The captured target changed; cancel and reopen Rename".into(),
            )));
            return;
        }
        let Some(connection) = &self.connection else {
            return;
        };
        let result = match naming.capture.clone() {
            Target::Project(capture) => connection
                .rename_project(capture, name)
                .map(Ticket::Registry),
            Target::Workspace(capture) => connection
                .rename_workspace(capture, name)
                .map(Ticket::Registry),
            Target::Session(capture) => connection
                .rename_session(capture, name)
                .map(Ticket::Session),
        };
        match result {
            Ok(ticket) => {
                naming.ticket.set(Some(ticket));
                naming.phase.set(Some(Phase::Pending));
            }
            Err(error) => naming.phase.set(Some(Phase::Failed(error))),
        }
    }

    pub(crate) fn cancel_name(&self) {
        let Some(naming) = self.naming.get_untracked() else {
            return;
        };
        if naming.composing.get_untracked() {
            return;
        }
        // Closing an observer is not cancellation of an admitted mutation.
        if matches!(
            naming.phase.get_untracked(),
            Some(Phase::Pending | Phase::Unknown(_))
        ) {
            naming.visible.set(false);
        } else {
            self.naming.set(None);
        }
        if !self.close_confirmation_open() {
            naming.trigger.focus();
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
        if self.can_resume_name() && !naming.visible.get_untracked() {
            // Custody survives dismissal; a dismissed presentation never does.
            let mut resumed = naming;
            resumed.token = Rc::new(());
            batch(|| {
                self.naming.set(Some(resumed.clone()));
                resumed.visible.set(true);
            });
        }
        true
    }

    pub(crate) fn check_name(&self) {
        let Some(naming) = self.naming.get_untracked() else {
            return;
        };
        if let Some(ticket) = naming.ticket.get_untracked()
            && let Err(error) = ticket.check()
        {
            naming.phase.set(Some(Phase::Unknown(error)));
        }
    }

    pub(super) fn poll_name(&self) {
        let Some(naming) = self.naming.get_untracked() else {
            return;
        };
        let Some(ticket) = naming.ticket.get_untracked() else {
            return;
        };
        let phase = ticket.phase();
        if naming.phase.get_untracked().as_ref() != Some(&phase) {
            naming.phase.set(Some(phase.clone()));
        }
        if matches!(phase, Phase::Failed(_)) {
            naming.ticket.set(None);
        }
        if matches!(phase, Phase::Completed) {
            self.naming.set(None);
            if naming.visible.get_untracked() && !self.close_confirmation_open() {
                naming.trigger.focus();
            }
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
            && self.model.with(|model| session_current(capture, model))
    }

    pub(crate) fn rename_session(&self, capture: SessionCapture, trigger: ElementRef) {
        if !self.can_rename_session(&capture) {
            return;
        }
        let value = self.model.with_untracked(|model| {
            model
                .sessions
                .iter()
                .find(|row| row.key == capture.session)
                .map(|row| row.title.clone())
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
