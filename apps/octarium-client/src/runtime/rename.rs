//! Captured workspace/session rename, original request custody and non-replaying probes.
pub(crate) use octarium_ui_surface::window::rename::RenamePhase as Phase;
use octarium_ui_workspace::registry::rename::{
    self as registry_rename, AppliedRename, Capture as _, Publication, Target,
};

use super::*;
use crate::ipc::RegistryCommandObservation;

#[cfg(test)]
pub(crate) mod tests;

pub(crate) use octarium_ui_workspace::registry::rename::{
    NameError, ProjectCapture, WorkspaceCapture as Capture, validate_name, validate_registry_name,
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
            .try_send(PaneIntent::new(Queued(queued), Queued::dispatch))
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
