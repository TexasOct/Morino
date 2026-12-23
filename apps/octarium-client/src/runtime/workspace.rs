//! Control connection, project registration and workspace acquisition.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
};

use octarium_api::{ErrorCode, ServiceId, SessionKey, WorkspaceKey};

use crate::{
    InvalidationReason,
    logging::FailureCause,
    runtime::{
        Worker,
        connection::{Action, Connection, ProvisionedWorkspace},
        failure::Failure,
    },
};
mod acquisition;
pub(crate) mod backend;
mod connect;
pub(super) mod host;
pub(super) mod prewarm;

#[cfg(test)]
mod tests;

use octarium_domain::workspace::ProjectId;
use octarium_ui_workspace::{
    SourceError,
    selection::Opening,
    snapshot::{Snapshot, Status},
};

pub(crate) type ProjectRegistration = Receiver<Result<ProjectId, String>>;

pub(in crate::runtime) struct AddProject {
    root: PathBuf,
    request: u64,
    service: ServiceId,
    result: SyncSender<Result<ProjectId, String>>,
}

impl Connection {
    #[cfg(feature = "service-tests")]
    pub(crate) fn workspace_lane(
        &self,
        workspace: &WorkspaceKey,
    ) -> Option<std::sync::Arc<crate::ipc::backend::RemoteWorkspace>> {
        self.workspace_lanes.try_live(workspace)
    }

    /// Register only the project. Return its authoritative ID separately from
    /// the coalesced registry publication.
    pub(crate) fn add_project(
        &self,
        root: PathBuf,
        request: u64,
        service: ServiceId,
    ) -> Result<ProjectRegistration, String> {
        if self.stop.load(Ordering::Acquire) {
            return Err("The connection worker has stopped".into());
        }
        let (result, receipt) = mpsc::sync_channel(1);
        self.projects
            .try_send(AddProject {
                root,
                request,
                service,
                result,
            })
            .map_err(|_| "A project is already being added; try again shortly".to_owned())?;
        Ok(receipt)
    }

    pub(crate) fn reconnect(&self) -> Result<u64, String> {
        self.submit(None, Action::Connect)
    }

    pub(crate) fn select_with_hints(
        &self,
        key: WorkspaceKey,
        hints: Vec<SessionKey>,
    ) -> Result<u64, String> {
        let next = self.submit(None, |request| Action::Select(request, key, None, hints))?;
        // Navigation invalidates queued file creations before the worker runs.
        self.withdraw_file_create();
        Ok(next)
    }

    /// Invalidate waiting file-create admissions; dispatched originals live on.
    fn withdraw_file_create(&self) {
        if let Some(files) = self.features.files.as_ref() {
            files.withdraw_file_create();
        }
    }

    pub(crate) fn select_provisioned(
        &self,
        key: WorkspaceKey,
        original_request: u64,
        daemon: ServiceId,
        project: ProjectId,
    ) -> Result<u64, String> {
        self.submit(Some(original_request), |request| {
            Action::Select(
                request,
                key,
                Some(ProvisionedWorkspace { daemon, project }),
                Vec::new(),
            )
        })
    }

    fn submit(
        &self,
        expected: Option<u64>,
        action: impl FnOnce(u64) -> Action,
    ) -> Result<u64, String> {
        let mut pending = self
            .actions
            .try_lock()
            .map_err(|_| "Connection worker is busy; try the selection again")?;
        let current = self.request.load(Ordering::Acquire);
        if expected.is_some_and(|expected| expected != current) {
            return Err("Workspace selection changed".into());
        }
        let next = current
            .checked_add(1)
            .ok_or("Connection request sequence exhausted")?;
        // Publish the new request before the background worker processes
        // navigation. A stopping worker refuses the advance.
        if self.stop.load(Ordering::Acquire) {
            return Err("The connection worker has stopped".into());
        }
        self.request.store(next, Ordering::Release);
        // A single latest-intent slot coalesces rapid selections. Publish the fence
        // under the same lock, so rejection cannot roll back an already seen intent.
        *pending = Some(action(next));
        drop(pending);
        self.wake_worker();
        Ok(next)
    }

    #[cfg(any(test, feature = "service-tests"))]
    pub(crate) fn select(&self, key: WorkspaceKey) -> Result<u64, String> {
        self.select_with_hints(key, Vec::new())
    }
}

impl Worker {
    /// One chosen project root per turn: register it and publish the refreshed
    /// registry. A failure is reported once and never retried.
    pub(super) fn add_projects(&mut self) -> bool {
        let Ok(AddProject {
            root,
            request,
            service,
            result,
        }) = self.project_roots.try_recv()
        else {
            return false;
        };
        if !self.current_registry(request, &service) {
            let _ = result.try_send(Err(
                "The project registry changed before registration".into()
            ));
            return false;
        }
        let added = self
            .add_project(&root, request, &service)
            .map_err(|error| format!("Could not add {}: {error}", root.display()));
        let changed = added.is_ok();
        let _ = result.try_send(added);
        changed
    }

    /// Validate and register the project without provisioning a workspace.
    fn add_project(
        &mut self,
        root: &Path,
        request: u64,
        service: &ServiceId,
    ) -> Result<ProjectId, String> {
        let control = self.daemons.control_for_service(&self.backend, service)?;
        let (project, registry) =
            octarium_ui_workspace::registry::register_project(control, service, root, || {
                !self.stop.load(Ordering::Acquire) && self.current_registry(request, service)
            })?;
        if self.daemons.update_registry_for(service, &registry)
            && self.model.registry_service.as_ref() == Some(service)
        {
            self.model.registry(&service.backend, &registry);
        }
        self.model.error = None;
        if self.model.status != Status::Observing {
            self.model.status = Status::ProjectAdded(project.display_name);
        }
        Ok(project.id)
    }
}

pub(super) fn opening<'a>(model: &'a Snapshot, request: &AtomicU64) -> Opening<'a> {
    Opening {
        admitted_request: request.load(Ordering::Acquire),
        worker_request: model.request,
        target: model
            .selected
            .as_ref()
            .filter(|_| model.status == Status::OpeningWorkspace),
    }
}

pub(super) fn source_failure<E: Into<Failure>>(error: SourceError<E>) -> Failure {
    match error {
        SourceError::Lease(error) => error.into(),
        SourceError::Changed => Failure::new(
            FailureCause::Link(
                InvalidationReason::StaleEpoch,
                Some(ErrorCode::StaleService),
            ),
            "Daemon service changed. Reconnect explicitly.",
        ),
    }
}
