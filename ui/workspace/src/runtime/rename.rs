//! Captured workspace/project rename custody, commands, and tickets.

use std::{future::Future, pin::Pin};

use morino_api::{Command, ServiceId};

pub use crate::registry::rename::{
    AppliedRename, NameError, OriginalObservation, Phase, PreparedRename, ProjectCapture,
    Publication, Target, WorkspaceCapture, validate_name, validate_registry_name,
};
use crate::{registry::rename, snapshot::Snapshot};

#[derive(Clone)]
pub enum RegistryCapture {
    Workspace(WorkspaceCapture),
    Project(ProjectCapture),
}

impl rename::Capture for RegistryCapture {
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
    pub fn command(&self, model: &Snapshot, name: &str) -> Result<Command, String> {
        match self {
            Self::Workspace(capture) => capture.command(
                model.can_manage_archive_for(capture.request, &capture.service),
                model.workspaces_for_backend(&capture.service.backend),
                name,
            ),
            Self::Project(capture) => capture.rename(
                model.can_manage_archive_for(capture.request, &capture.service),
                model.projects_for_backend(&capture.service.backend),
                name,
            ),
        }
    }
}

pub type RenameQueue<Obs> = rename::Queued<RegistryCapture, Obs>;
pub type WorkspaceRenames<Obs> = rename::Renames<RegistryCapture, Obs>;

#[derive(Clone)]
pub struct RenameTicket<Obs>(pub(super) rename::Ticket<RegistryCapture, Obs>);

pub fn queue_rename<Obs: OriginalObservation + Send + 'static>(
    capture: RegistryCapture,
    name: String,
) -> (RenameQueue<Obs>, RenameTicket<Obs>) {
    let (queued, ticket) = RenameQueue::new(capture, name);
    (queued, RenameTicket(ticket))
}

impl<Obs: OriginalObservation + Send + 'static> RenameTicket<Obs> {
    pub fn phase(&self) -> Phase {
        self.0.phase()
    }

    pub fn check_future(&self) -> Result<Pin<Box<dyn Future<Output = ()> + Send>>, String> {
        let future = self.0.check()?;
        Ok(Box::pin(future))
    }
}
