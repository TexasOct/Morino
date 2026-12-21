//! Daemon-control and client-store host bridge for `octarium_ui_workspace::runtime::WorkspaceRuntime`.

use crate::runtime::lifecycle::WorkerTurn;
use std::{future::Future, pin::Pin, sync::atomic::Ordering, time::Duration};

use octarium_api::{ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use octarium_domain::workspace::ProjectId;
use octarium_ui_workspace::{
    registry::{
        self as workspace_registry, DraftSettings, DraftSettingsReceipt,
        archive::{self as registry_archive, ProjectRemoval},
    },
    runtime::{
        ArchiveAction, CreateWorkspaceAction, DraftSettingsResult, DraftWorktreeJob, HostAction,
        HostPathsAction, HostPathsRequest, LocalTlsAction, PairingAction, PairingRequest,
        RegistryCapture, WorkspaceRuntimeHost,
    },
    snapshot::{HostChange, RemoveProject, Snapshot, Status},
};

use crate::{
    async_runtime,
    ipc::{PreparedRegistryCommand, RegistryCommandObservation},
    runtime::Worker,
};

#[cfg(test)]
use crate::runtime::{Connection, PaneIntent};
#[cfg(test)]
use octarium_sync::PoisonExt;
#[cfg(test)]
use std::sync::{Arc, Mutex};

#[cfg(test)]
#[derive(Default)]
pub(in crate::runtime) struct Refreshes(Arc<Mutex<std::collections::HashSet<RefreshKey>>>);

#[cfg(test)]
#[derive(Clone, Eq, Hash, PartialEq)]
struct RefreshKey {
    request: u64,
    service: ServiceId,
    operation: octarium_api::workspace::drafts::WorkspaceProvisioningId,
}

#[cfg(test)]
pub(in crate::runtime) struct Refresh {
    active: Arc<Mutex<std::collections::HashSet<RefreshKey>>>,
    key: RefreshKey,
}

#[cfg(test)]
impl Refreshes {
    fn admit(&self, key: RefreshKey) -> Option<Refresh> {
        self.0
            .lock_or_recover()
            .insert(key.clone())
            .then(|| Refresh {
                active: self.0.clone(),
                key,
            })
    }
}

#[cfg(test)]
impl Drop for Refresh {
    fn drop(&mut self) {
        self.active.lock_or_recover().remove(&self.key);
    }
}

#[cfg(test)]
impl Connection {
    /// Request a read-only registry refresh after a settled first send.
    pub(crate) fn refresh_draft_registry(
        &self,
        request: u64,
        service: ServiceId,
        operation: octarium_api::workspace::drafts::WorkspaceProvisioningId,
    ) {
        if !self.stop.load(Ordering::Acquire)
            && self.request.load(Ordering::Acquire) == request
            && let Some(refresh) = self.registry_refreshes.admit(RefreshKey {
                request,
                service,
                operation,
            })
        {
            let _ = self
                .panes
                .try_send(PaneIntent::new(refresh, |refresh, worker| {
                    worker.refresh_registry(refresh.key.request, &refresh.key.service);
                }));
        }
    }
}

impl Worker {
    pub(in crate::runtime) fn current_registry(&self, request: u64, service: &ServiceId) -> bool {
        workspace_registry::current(
            request,
            self.request.load(Ordering::Acquire),
            self.model.matches_registry(request, service),
            self.model.connected
                || self
                    .daemons
                    .control_for_service(&self.backend, service)
                    .is_ok(),
            || self.daemons.has_connected_service(service),
        )
    }

    pub(in crate::runtime) fn refresh_registry(&mut self, request: u64, service: &ServiceId) {
        if !self.stop.load(Ordering::Acquire)
            && self.current_registry(request, service)
            && let Ok(control) = self.daemons.control_for_service(&self.backend, service)
            && let Ok(registry) = control.registry_snapshot_at(service)
            && !self.stop.load(Ordering::Acquire)
            && self.current_registry(request, service)
            && self.daemons.update_registry_for(service, &registry)
            && self.model.registry_service.as_ref() == Some(service)
        {
            self.model.registry(&service.backend, &registry);
            if self.model.status == Status::NoWorkspaces && !self.model.workspaces.is_empty() {
                self.model.status = Status::SelectWorkspace;
            }
        }
    }

    fn remove_project_inner(
        &mut self,
        service: &ServiceId,
        project: &ProjectId,
        version: RegistryVersion,
        workers: &mut octarium_ui_workspace::workers::WorkspaceWorkers,
    ) -> Result<(), String> {
        let control = self.daemons.control_for_service(&self.backend, service)?;
        let registry = control.registry_snapshot_at(service).map_err(detail)?;
        let lane = control.registry_client_at(service).map_err(detail)?;
        let removal = ProjectRemoval::prepare(
            lane.requests().as_ref(),
            registry,
            service,
            project,
            version,
        )?;
        let mut guards = Vec::new();
        for key in removal.keys() {
            // Borrow the turn's fields directly: `control` keeps a shared
            // borrow of `self.daemons` for this scope.
            let scope_healthy = self.scope_healthy();
            let mut turn = WorkerTurn {
                stop: &self.stop,
                request: &self.request,
                active_request: self.model.request,
                scope_healthy,
                tasks: &mut self.tasks,
                ui_wake: &self.ui_wake,
            };
            guards.extend(workers.prepare_archive(key, &mut turn)?);
        }
        if let Some(store) = self.presentation.get() {
            registry_archive::flush_before_project_removal(store)?;
        }
        let (keys, selected) = removal.commit(
            &self.workspace_lanes,
            lane.requests().as_ref(),
            self.model.selected.as_ref(),
        )?;
        for guard in guards {
            guard();
        }
        for key in &keys {
            self.workspace_lanes.forget(key);
            let mut turn = self.worker_turn();
            workers.event(
                octarium_ui_core::runtime::worker::WorkerEvent::Archived { key },
                &mut turn,
            );
        }
        if let Some(key) = selected {
            self.clear_archived_selection(&key, workers);
        }
        if let Some(store) = self.presentation.get() {
            let mut first_error = None;
            for key in keys {
                if let Err(error) = registry_archive::sync_archived_layout(store, key, true)
                    && first_error.is_none()
                {
                    first_error = Some(error);
                }
            }
            if let Some(error) = first_error {
                return Err(error);
            }
        }
        Ok(())
    }

    fn read_workspace_archives(
        &self,
        service: &ServiceId,
    ) -> Result<
        (
            RegistryVersion,
            Vec<octarium_domain::workspace::WorkspaceDefinition>,
        ),
        String,
    > {
        let control = self.daemons.control_for_service(&self.backend, service)?;
        let lane = control.registry_client_at(service).map_err(detail)?;
        registry_archive::ArchiveLane::archives(lane.requests().as_ref())
    }

    fn change_workspace_archive(
        &mut self,
        service: &ServiceId,
        key: &WorkspaceKey,
        version: RegistryVersion,
        archived: bool,
        workers: &mut octarium_ui_workspace::workers::WorkspaceWorkers,
    ) -> Result<(), String> {
        let control = self.daemons.control_for_service(&self.backend, service)?;
        let lane = control.registry_client_at(service).map_err(detail)?;
        let archive_guards = if archived {
            let scope_healthy = self.scope_healthy();
            let mut turn = WorkerTurn {
                stop: &self.stop,
                request: &self.request,
                active_request: self.model.request,
                scope_healthy,
                tasks: &mut self.tasks,
                ui_wake: &self.ui_wake,
            };
            workers.prepare_archive(key, &mut turn)?
        } else {
            Vec::new()
        };
        registry_archive::change_archive(
            &self.workspace_lanes,
            lane.requests().as_ref(),
            service,
            key,
            version,
            archived,
        )?;
        for guard in archive_guards {
            guard();
        }
        if archived {
            self.workspace_lanes.forget(key);
            let mut turn = self.worker_turn();
            workers.event(
                octarium_ui_core::runtime::worker::WorkerEvent::Archived { key },
                &mut turn,
            );
        }
        if archived && self.model.selected.as_ref() == Some(key) {
            self.clear_archived_selection(key, workers);
        }
        if let Some(store) = self.presentation.get() {
            registry_archive::sync_archived_layout(store, key.clone(), archived).map_err(|e| {
                format!("Registry change completed; local layout update failed: {e}")
            })?;
        }
        self.model.error = None;
        Ok(())
    }

    fn clear_archived_selection(
        &mut self,
        key: &WorkspaceKey,
        workers: &mut octarium_ui_workspace::workers::WorkspaceWorkers,
    ) {
        let _ = self.withdraw_workspace_bindings_with(
            workers,
            octarium_ui_core::runtime::scope::DetachReason::Navigate,
        );
        if let Some(mut observation) = self.observation.take() {
            observation.observer.withdraw();
        }
        self.has_observed_content = false;
        self.model.archive.deselected = Some(key.clone());
        self.model.selected = None;
        self.model.service = None;
        self.model.status = if self.model.preferred_available_workspace().is_some() {
            Status::SelectWorkspace
        } else {
            Status::NoWorkspaces
        };
    }
}

impl registry_archive::ArchiveLease for crate::RemoteWorkspace {
    type Lane = octarium_ui_core::ipc::request::Requests;

    fn archive_lane(&self) -> &Self::Lane {
        self.client().requests().as_ref()
    }

    fn mark_archived(&self) {
        Self::mark_archived(self);
    }
}

impl WorkspaceRuntimeHost<RegistryCommandObservation> for Worker {
    type PreparedRename = PreparedRegistryCommand;

    fn is_stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn current_request(&self) -> u64 {
        self.request.load(Ordering::Acquire)
    }

    fn snapshot(&self) -> &Snapshot {
        &self.model
    }

    fn snapshot_mut(&mut self) -> &mut Snapshot {
        &mut self.model
    }

    fn current_registry(&self, request: u64, service: &ServiceId) -> bool {
        Worker::current_registry(self, request, service)
    }

    fn refresh_registry(&mut self, request: u64, service: &ServiceId) {
        Worker::refresh_registry(self, request, service)
    }

    fn remove_project(
        &mut self,
        action: RemoveProject,
        workers: &mut octarium_ui_workspace::workers::WorkspaceWorkers,
    ) {
        let RemoveProject {
            request,
            service,
            project,
            version,
        } = action;
        if !self.current_registry(request, &service) {
            return;
        }
        let result = self.remove_project_inner(&service, &project, version, workers);
        self.model.error = result.err();
        self.refresh_registry(request, &service);
        if self
            .model
            .archive
            .scope
            .as_ref()
            .is_some_and(|(_, owner)| owner == &service)
        {
            self.workspace_archive(
                ArchiveAction {
                    request,
                    service,
                    change: None,
                },
                workers,
            );
        }
        self.publish();
    }

    fn change_host(&mut self, action: HostAction) {
        let HostAction {
            service,
            version,
            change,
            reply,
        } = action;
        let outcome = (|| {
            let control = self.daemons.control_for_service(&self.backend, &service)?;
            let lane = control.registry_client_at(&service).map_err(detail)?;
            let mutation = match change {
                HostChange::Name(name) => {
                    workspace_registry::set_host_name(lane.requests(), &service, version, name)
                        .map_err(|error| error.to_string())
                }
                HostChange::ProjectArchived { project, archived } => {
                    workspace_registry::set_project_archived(
                        lane.requests(),
                        &service,
                        project.as_path(),
                        version,
                        archived,
                    )
                    .map_err(|error| error.to_string())
                }
                HostChange::ProjectName { project, name } => lane
                    .registry_command(&octarium_api::Command::RenameProject {
                        backend: service.backend.clone(),
                        project,
                        expected_generation: version.generation,
                        expected_revision: version.revision,
                        name,
                    })
                    .map(|_| ())
                    .map_err(detail),
                HostChange::RegisterProject(root) => lane
                    .validate_project(&root)
                    .map_err(detail)
                    .and_then(|project| {
                        lane.register_project(
                            project.id.as_path(),
                            project.display_name,
                            project.description,
                        )
                        .map(|_| ())
                        .map_err(detail)
                    }),
            };
            let mut registry = control.registry_snapshot_at(&service);
            for _ in 0..4 {
                if !matches!(&registry, Err(crate::ipc::RemoteError::Operation(error)) if error.code == octarium_api::ErrorCode::Busy)
                    || self.stop.load(Ordering::Acquire)
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
                registry = control.registry_snapshot_at(&service);
            }
            match registry {
                Ok(registry) => {
                    if self.daemons.update_registry_for(&service, &registry)
                        && self.model.registry_service.as_ref() == Some(&service)
                    {
                        self.model.registry(&service.backend, &registry);
                    }
                    mutation
                }
                Err(error) => mutation.and_then(|()| {
                    Err(format!(
                        "Saved, but could not refresh this host: {}",
                        detail(error)
                    ))
                }),
            }
        })();
        let _ = reply.try_send(outcome);
    }

    fn local_tls(&self, action: LocalTlsAction) {
        let result = self
            .daemons
            .local_control_at(&self.backend, &action.service)
            .map_err(detail)
            .and_then(|control| {
                control
                    .local_tls_settings(&action.service, action.enabled)
                    .map_err(detail)
            });
        let _ = action.reply.try_send(result);
    }

    fn pairing(&self, action: PairingAction) {
        let control = self
            .daemons
            .pairing_control_at(&self.backend, &action.service)
            .map_err(detail);
        match action.request {
            PairingRequest::Begin(reply) => {
                let _ = reply.try_send(
                    control.and_then(|c| c.pairing_begin(&action.service).map_err(detail)),
                );
            }
            PairingRequest::Status(reply) => {
                let _ = reply.try_send(
                    control.and_then(|c| c.pairing_status(&action.service).map_err(detail)),
                );
            }
            PairingRequest::Decide {
                request_id,
                approve,
                reply,
            } => {
                let _ = reply.try_send(control.and_then(|c| {
                    c.pairing_decide(&action.service, request_id, approve)
                        .map_err(detail)
                }));
            }
            PairingRequest::Cancel(reply) => {
                let _ = reply.try_send(
                    control.and_then(|c| c.pairing_cancel(&action.service).map_err(detail)),
                );
            }
            PairingRequest::Revoke { device_id, reply } => {
                let _ = reply
                    .try_send(control.and_then(|c| {
                        c.pairing_revoke(&action.service, device_id).map_err(detail)
                    }));
            }
        }
    }

    fn host_paths(&self, action: HostPathsAction) {
        let control = match self
            .daemons
            .control_for_service(&self.backend, &action.service)
        {
            Ok(control) => control.clone(),
            Err(error) => {
                let msg = error.to_owned();
                match action.request {
                    HostPathsRequest::Browse { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                    HostPathsRequest::CreateDirectory { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                    HostPathsRequest::CloneRepository { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                }
                return;
            }
        };
        let service = action.service;
        async_runtime::spawn_blocking(move || match action.request {
            HostPathsRequest::Browse {
                query,
                limit,
                reply,
            } => {
                let _ = reply.try_send(
                    control
                        .host_browse_directories(&service, query, limit)
                        .map_err(detail),
                );
            }
            HostPathsRequest::CreateDirectory {
                parent,
                name,
                reply,
            } => {
                let _ = reply.try_send(
                    control
                        .host_create_directory(&service, parent, name)
                        .map_err(detail),
                );
            }
            HostPathsRequest::CloneRepository {
                url,
                parent,
                folder_name,
                reply,
            } => {
                let _ = reply.try_send(
                    control
                        .host_clone_repository(&service, url, parent, folder_name)
                        .map_err(detail),
                );
            }
        });
    }

    fn workspace_archive(
        &mut self,
        action: ArchiveAction,
        workers: &mut octarium_ui_workspace::workers::WorkspaceWorkers,
    ) {
        let ArchiveAction {
            request,
            service,
            change,
        } = action;
        if !self.current_registry(request, &service) {
            return;
        }
        self.model.archive.scope = Some((request, service.clone()));
        self.model.archive.error = None;
        if let Some((key, version, archived)) = change
            && let Err(error) =
                self.change_workspace_archive(&service, &key, version, archived, workers)
        {
            self.model.error = Some(error.clone());
            self.model.archive.error = Some(error);
        }
        let registry = match self.daemons.control_for_service(&self.backend, &service) {
            Ok(control) => {
                let mut result = control.registry_snapshot_at(&service);
                for _ in 0..4 {
                    if !matches!(&result, Err(crate::ipc::RemoteError::Operation(error)) if error.code == octarium_api::ErrorCode::Busy)
                        || !self.current_registry(request, &service)
                        || self.stop.load(Ordering::Acquire)
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                    result = control.registry_snapshot_at(&service);
                }
                result.map_err(detail)
            }
            Err(error) => Err(error.into()),
        };
        if !self.current_registry(request, &service) || self.stop.load(Ordering::Acquire) {
            return;
        }
        match registry {
            Ok(registry) => {
                if self.daemons.update_registry_for(&service, &registry)
                    && self.model.registry_service.as_ref() == Some(&service)
                {
                    self.model.registry(&service.backend, &registry);
                    if self.model.selected.is_none() {
                        self.model.status = if self.model.workspaces.is_empty() {
                            Status::NoWorkspaces
                        } else {
                            Status::SelectWorkspace
                        };
                    }
                }
            }
            Err(error) if self.model.archive.error.is_none() => {
                let error = format!(
                    "Unable to refresh the workspace list; reopen Archives to retry: {error}"
                );
                self.model.error = Some(error.clone());
                self.model.archive.error = Some(error);
            }
            Err(_) => {}
        }
        let mut services = self.daemons.connected_services(&self.backend);
        if !services.contains(&service) {
            services.push(service.clone());
        }
        let mut hosts = Vec::new();
        let mut primary_result = None;
        let mut service_error = None;
        let mut first_error = None;
        for target_service in services {
            match self.read_workspace_archives(&target_service) {
                Ok((version, rows)) => {
                    if target_service == service {
                        primary_result = Some((version.clone(), rows.clone()));
                    }
                    hosts.push(octarium_ui_workspace::snapshot::HostArchive {
                        service: target_service,
                        version,
                        rows,
                    });
                }
                Err(error) => {
                    if target_service == service {
                        service_error = Some(error.clone());
                    }
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        self.model.archive.hosts = hosts;
        if let Some((version, rows)) = primary_result {
            self.model.archive.version = Some(version);
            self.model.archive.rows = rows;
        } else {
            self.model.archive.version = None;
            self.model.archive.rows.clear();
            if self.model.archive.error.is_none() {
                self.model.archive.error = service_error.or_else(|| {
                    self.model
                        .archive
                        .hosts
                        .is_empty()
                        .then_some(first_error)
                        .flatten()
                });
            }
        }
    }

    fn create_workspace(
        &mut self,
        action: &CreateWorkspaceAction,
    ) -> Result<(WorkspaceKey, ProjectId), String> {
        let admitted = !self.stop.load(Ordering::Acquire)
            && self.current_registry(action.request, &action.service);
        let projects = self
            .daemons
            .projects_for_backend(&action.service.backend, &self.model.projects);
        let workspaces = self
            .daemons
            .workspaces_for_backend(&action.service.backend, &self.model.workspaces);

        let result = workspace_registry::DraftCreation {
            service: &action.service,
            project: action.project.clone(),
            title: &action.title,
            worktree_base: action.worktree_base.clone(),
        }
        .execute(
            admitted,
            projects.iter().map(|row| (&row.id, row.archived)),
            workspaces
                .iter()
                .map(|row| (&row.project_id, row.title.as_str())),
            |service| self.daemons.control_for_service(&self.backend, service),
        )?;
        self.refresh_registry(action.request, &action.service);
        Ok(result)
    }

    fn read_draft_settings(&mut self, draft: DraftSettings, result: DraftSettingsResult) {
        let current = draft.backend == draft.service.backend
            && self.current_registry(draft.request, &draft.service)
            && self
                .daemons
                .projects_for_backend(&draft.backend, &self.model.projects)
                .iter()
                .any(|row| !row.archived && row.id.as_path() == draft.project);
        let transport = if current {
            self.daemons
                .control_for_service(&self.backend, &draft.service)
                .map_err(str::to_owned)
        } else {
            Err("The selected project belongs to a stale connection".into())
        };
        let receipt: DraftSettingsReceipt = draft.read(transport);
        if let Ok(mut slot) = result.lock() {
            *slot = Some(receipt);
        }
    }

    fn draft_worktree(&self, job: DraftWorktreeJob) {
        let DraftWorktreeJob { source, reply } = job;
        if !self.current_registry(source.request, &source.service)
            || !self
                .daemons
                .projects_for_backend(&source.service.backend, &self.model.projects)
                .iter()
                .any(|row| row.id == source.project)
        {
            let _ = reply.try_send(Err("The source project changed".into()));
            return;
        }
        let control = match self
            .daemons
            .control_for_service(&self.backend, &source.service)
        {
            Ok(control) => control.clone(),
            Err(error) => {
                let _ = reply.try_send(Err(error.into()));
                return;
            }
        };
        let request = self.request.clone();
        let stop = self.stop.clone();
        async_runtime::spawn_blocking(move || {
            let result = source.read(
                &control,
                request.load(Ordering::Acquire),
                stop.load(Ordering::Acquire),
            );
            let _ = reply.try_send(result);
        });
    }

    fn prepare_registry_rename(
        &self,
        capture: &RegistryCapture,
        name: &str,
    ) -> Result<Self::PreparedRename, String> {
        let (request, service) = octarium_ui_workspace::registry::rename::Capture::scope(capture);
        if !self.current_registry(request, service) {
            return Err("The captured registry authority changed".into());
        }
        self.daemons
            .control_for_service(&self.backend, service)?
            .prepare_registry_command(service, &capture.command(&self.model, name)?)
            .map_err(|error| error.to_string())
    }

    fn spawn_rename(&self, future: Pin<Box<dyn Future<Output = ()> + Send>>) {
        async_runtime::spawn(future);
    }
}

fn detail(error: impl std::fmt::Display) -> String {
    error.to_string()
}
