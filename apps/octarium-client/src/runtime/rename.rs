//! Captured workspace/session rename, original request custody and non-replaying probes.
use octarium_client_workspace::{
    registry_naming::{AppliedRename, Target},
    registry_rename::{self, Capture as _, Publication},
};
pub(crate) use octarium_ui_sessions::controller::naming::SessionCapture;
use octarium_ui_sessions::controller::naming::SessionTicket;
pub(crate) use octarium_ui_surface::window::rename::RenamePhase as Phase;

use super::*;
use crate::ipc::RegistryCommandObservation;

#[cfg(test)]
pub(crate) mod tests;

pub(crate) use super::{
    project::ProjectCapture,
    workspace::controller::naming::{Capture, validate_name},
};

#[derive(Clone)]
pub(super) enum RegistryCapture {
    Workspace(Capture),
    Project(ProjectCapture),
}

impl registry_rename::Capture for RegistryCapture {
    fn scope(&self) -> (u64, &ServiceId) {
        match self {
            Self::Workspace(capture) => (capture.request, &capture.service),
            Self::Project(capture) => (capture.request, &capture.service),
        }
    }

    fn target(&self) -> Target<'_> {
        match self {
            Self::Workspace(capture) => Target::Workspace {
                key: &capture.workspace,
                naming: &capture.naming,
            },
            Self::Project(capture) => Target::Project {
                id: &capture.project,
                version: &capture.version,
            },
        }
    }
}

impl RegistryCapture {
    fn command(&self, model: &Snapshot, name: &str) -> Result<Command, String> {
        match self {
            Self::Workspace(c) => c.command(
                model.matches_registry(c.request, &c.service),
                &model.workspaces,
                name,
            ),
            Self::Project(c) => c.rename(
                model.matches_registry(c.request, &c.service),
                &model.projects,
                name,
            ),
        }
    }
}

type RegistryQueue = registry_rename::Queued<RegistryCapture, RegistryCommandObservation>;
pub(super) type Renames = registry_rename::Renames<RegistryCapture, RegistryCommandObservation>;

#[derive(Clone)]
pub(crate) struct Ticket(registry_rename::Ticket<RegistryCapture, RegistryCommandObservation>);

impl Ticket {
    pub(crate) fn phase(&self) -> Phase {
        match self.0.phase() {
            registry_rename::Phase::Pending => Phase::Pending,
            registry_rename::Phase::Completed => Phase::Completed,
            registry_rename::Phase::Failed(reason) => Phase::Failed(reason),
            registry_rename::Phase::Unknown(reason) => Phase::Unknown(reason),
        }
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        crate::async_runtime::spawn(self.0.check()?);
        Ok(())
    }
}

pub(super) struct Queued(RegistryQueue);

impl Queued {
    pub(super) fn dispatch(self, worker: &mut Worker) {
        worker.begin_registry_rename(self.0);
    }
}

impl Connection {
    pub(crate) fn rename_workspace(
        &self,
        capture: Capture,
        name: String,
    ) -> Result<Ticket, String> {
        self.rename_registry(RegistryCapture::Workspace(capture), name)
    }

    pub(crate) fn rename_project(
        &self,
        capture: ProjectCapture,
        name: String,
    ) -> Result<Ticket, String> {
        self.rename_registry(RegistryCapture::Project(capture), name)
    }

    fn rename_registry(&self, capture: RegistryCapture, name: String) -> Result<Ticket, String> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != capture.scope().0
        {
            return Err("The captured registry observation changed".into());
        }
        let (queued, ticket) = RegistryQueue::new(capture, name);
        self.panes
            .try_send(PaneIntent::RenameRegistry(Queued(queued)))
            .map_err(|_| "The rename command mailbox is busy or unavailable".to_owned())?;
        Ok(Ticket(ticket))
    }
}

impl Worker {
    pub(super) fn poll_workspace_rename(&mut self) -> bool {
        let mut renames = std::mem::take(&mut self.renames);
        let changed = renames.poll(|request, service, publication| match publication {
            Publication::Applied(AppliedRename::Workspace(rename)) => {
                if let Some(row) = self
                    .model
                    .workspaces
                    .iter_mut()
                    .find(|row| &row.key == rename.key())
                {
                    rename.patch(
                        self.model.registry_service.as_ref(),
                        &mut row.title,
                        &mut row.naming,
                    );
                }
            }
            Publication::Applied(AppliedRename::Project(rename)) => {
                if !self.current_registry(request, service)
                    || !rename.covered_by(
                        self.model.registry_service.as_ref(),
                        self.model
                            .projects
                            .iter()
                            .map(|row| (&row.id, row.version.as_ref(), row.title.as_str())),
                    )
                {
                    self.refresh_registry(request, service);
                }
            }
            Publication::Readback => self.refresh_registry(request, service),
        });
        self.renames = renames;
        changed
    }

    #[cfg(test)]
    fn begin_workspace_rename(&mut self, capture: Capture, name: String) -> Ticket {
        let (queued, ticket) = RegistryQueue::new(RegistryCapture::Workspace(capture), name);
        self.begin_registry_rename(queued);
        Ticket(ticket)
    }

    fn begin_registry_rename(&mut self, queued: RegistryQueue) {
        let mut renames = std::mem::take(&mut self.renames);
        let executor = renames.begin(
            queued,
            || self.stop.load(Ordering::Acquire),
            || self.request.load(Ordering::Acquire),
            |capture, name| {
                let (request, service) = capture.scope();
                if !self.current_registry(request, service) {
                    return Err("The captured registry authority changed".into());
                }
                self.daemons
                    .control_for_service(&self.backend, service)?
                    .prepare_registry_command(service, &capture.command(&self.model, name)?)
                    .map_err(|error| error.to_string())
            },
        );
        self.renames = renames;
        if let Some(executor) = executor {
            crate::async_runtime::spawn(executor);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameError {
    Invalid,
    Duplicate,
    Unavailable,
}

impl std::fmt::Display for NameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Invalid => "Use a trimmed name of 1–256 bytes without control characters",
            Self::Duplicate => "A workspace in this project already has that name",
            Self::Unavailable => "Workspace unavailable",
        })
    }
}

pub(crate) fn validate_registry_name(name: &str) -> Result<(), NameError> {
    if name.trim().is_empty()
        || name.trim() != name
        || name.len() > 256
        || name.chars().any(char::is_control)
    {
        return Err(NameError::Invalid);
    }
    Ok(())
}

fn session_current(capture: &SessionCapture, model: &Snapshot) -> bool {
    capture.current(model.request, model.observed_scope(), &model.sessions)
}

pub(super) struct SessionQueued(Option<(SessionCapture, String, SessionTicket)>);

impl Drop for SessionQueued {
    fn drop(&mut self) {
        if let Some((_, _, ticket)) = self.0.take() {
            ticket.fail_before_dispatch("The connection closed before the rename was sent".into());
        }
    }
}

impl SessionQueued {
    pub(super) fn dispatch(mut self, worker: &mut Worker) {
        let (capture, name, ticket) = self.0.take().expect("queued rename consumed once");
        if worker.stop.load(Ordering::Acquire)
            || worker.request.load(Ordering::Acquire) != capture.request
            || !session_current(&capture, &worker.model)
        {
            ticket.fail_before_dispatch("The captured session observation changed".into());
            return;
        }
        let workspace = capture.session.workspace.clone();
        let service = capture.service.clone();
        if let Err(error) = worker.session_renames.start(
            crate::async_runtime::runtime(),
            capture,
            name,
            ticket.clone(),
            || {
                let observation = worker.observation.as_ref()?;
                (observation.service == service && observation.workspace.key() == &workspace).then(
                    || {
                        let owner: Arc<dyn Send + Sync> = observation.workspace.clone();
                        (observation.backend.clone(), owner)
                    },
                )
            },
        ) {
            ticket.fail_before_dispatch(error);
        }
    }
}

impl Connection {
    pub(crate) fn rename_session(
        &self,
        capture: SessionCapture,
        name: String,
    ) -> Result<SessionTicket, String> {
        if self.stop.load(Ordering::Acquire)
            || self.request.load(Ordering::Acquire) != capture.request
        {
            return Err("The captured session observation changed".into());
        }
        let ticket = SessionTicket::default();
        self.panes
            .try_send(PaneIntent::RenameSession(SessionQueued(Some((
                capture,
                name,
                ticket.clone(),
            )))))
            .map_err(|_| "The rename command mailbox is busy or unavailable".to_owned())?;
        Ok(ticket)
    }
}
