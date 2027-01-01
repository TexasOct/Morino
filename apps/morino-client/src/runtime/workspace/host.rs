//! Daemon-control and client-store host bridge for `morino_ui_workspace::runtime::WorkspaceRuntime`.

#[cfg(test)]
use std::sync::{Arc, Mutex};
use std::{fmt::Display, future::Future, pin::Pin, sync::atomic::Ordering, time::Duration};

#[cfg(test)]
use morino_api::workspace::drafts::WorkspaceProvisioningId;
use morino_api::{Command, ErrorCode, ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use morino_domain::workspace::{ProjectId, WorkspaceDefinition};
#[cfg(test)]
use morino_sync::PoisonExt;
use morino_ui_core::{
    ipc::request::Requests,
    runtime::{scope::DetachReason, worker::WorkerEvent},
};
use morino_ui_workspace::{
    registry::{
        self, DraftSettings, DraftSettingsReceipt,
        archive::{self, ProjectRemoval},
        rename::Capture,
    },
    runtime::{
        ArchiveAction, CreateWorkspaceAction, DraftSettingsResult, DraftWorktreeJob, HostAction,
        HostAgentsAction, HostAgentsRequest, HostPathsAction, HostPathsRequest, LocalTlsAction,
        PairingAction, PairingRequest, RegistryCapture, WorkspaceRuntimeHost,
    },
    snapshot::{HostArchive, HostChange, RemoveProject, Snapshot, Status},
    workers::WorkspaceWorkers,
};

#[cfg(test)]
use crate::runtime::{Connection, PaneIntent};
use crate::{
    RemoteWorkspace, async_runtime,
    ipc::{PreparedRegistryCommand, RegistryCommandObservation},
    runtime::{Worker, lifecycle::WorkerTurn},
};

#[cfg(test)]
#[derive(Default)]
pub(in crate::runtime) struct Refreshes(Arc<Mutex<std::collections::HashSet<RefreshKey>>>);

#[cfg(test)]
#[derive(Clone, Eq, Hash, PartialEq)]
struct RefreshKey {
    request: u64,
    service: ServiceId,
    operation: WorkspaceProvisioningId,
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
        operation: WorkspaceProvisioningId,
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
        registry::current(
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
        workers: &mut WorkspaceWorkers,
    ) -> Result<(), String> {
        let control = self
            .daemons
            .control_for_service(&self.backend, service)?
            .clone();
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
        let _ = self.release_prewarm_for_workspaces(removal.keys(), workers);
        if let Some(store) = self.presentation.get() {
            archive::flush_before_project_removal(store)?;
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
            workers.event(WorkerEvent::Archived { key }, &mut turn);
        }
        if let Some(key) = selected {
            self.clear_archived_selection(&key, workers);
        }
        if let Some(store) = self.presentation.get() {
            let mut first_error = None;
            for key in keys {
                if let Err(error) = archive::sync_archived_layout(store, key, true)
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
    ) -> Result<(RegistryVersion, Vec<WorkspaceDefinition>), String> {
        let control = self.daemons.control_for_service(&self.backend, service)?;
        let lane = control.registry_client_at(service).map_err(detail)?;
        archive::ArchiveLane::archives(lane.requests().as_ref())
    }

    fn refresh_archive_version(
        &self,
        service: &ServiceId,
        key: &WorkspaceKey,
        expected_generation: &str,
        archived: bool,
    ) -> Result<RegistryVersion, String> {
        if archived {
            let control = self.daemons.control_for_service(&self.backend, service)?;
            let registry = control.registry_snapshot_at(service).map_err(detail)?;
            let version = registry
                .version
                .ok_or_else(|| "The workspace registry version is unavailable".to_owned())?;
            if version.generation != expected_generation {
                return Err("The workspace registry changed; refresh and try again".to_owned());
            }
            if !registry
                .workspaces
                .iter()
                .any(|row| row.id == key.workspace)
            {
                return Err("The workspace archive state has already changed".to_owned());
            }
            Ok(version)
        } else {
            let (version, rows) = self.read_workspace_archives(service)?;
            if version.generation != expected_generation {
                return Err("The workspace registry changed; refresh and try again".to_owned());
            }
            if !rows.iter().any(|row| row.id == key.workspace) {
                return Err("The workspace archive state has already changed".to_owned());
            }
            Ok(version)
        }
    }

    fn change_workspace_archive(
        &mut self,
        service: &ServiceId,
        key: &WorkspaceKey,
        version: RegistryVersion,
        archived: bool,
        allow_stale_refresh: bool,
        workers: &mut WorkspaceWorkers,
    ) -> Result<(), String> {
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
        let released_in_flight_prewarm = if archived {
            self.release_prewarm_for_workspaces(std::slice::from_ref(key), workers)
        } else {
            false
        };
        let mut current_version = version;
        if allow_stale_refresh {
            current_version =
                self.refresh_archive_version(service, key, &current_version.generation, archived)?;
        }
        let control = self.daemons.control_for_service(&self.backend, service)?;
        let lane = control.registry_client_at(service).map_err(detail)?;
        let mut stale_retries_left: u8 = if allow_stale_refresh { 2 } else { 0 };
        let mut prewarm_busy_retries_left: u8 = if released_in_flight_prewarm { 6 } else { 0 };
        loop {
            match archive::change_archive_on_requests(
                &self.workspace_lanes,
                lane.requests().as_ref(),
                service,
                key,
                current_version.clone(),
                archived,
            ) {
                Ok(()) => break,
                Err(archive::ChangeArchiveError::StaleRevision(msg)) => {
                    if stale_retries_left > 0 && !self.stop.load(Ordering::Acquire) {
                        stale_retries_left -= 1;
                        current_version = self.refresh_archive_version(
                            service,
                            key,
                            &current_version.generation,
                            archived,
                        )?;
                        continue;
                    }
                    return Err(msg);
                }
                Err(archive::ChangeArchiveError::Busy(msg)) => {
                    if prewarm_busy_retries_left > 0 && !self.stop.load(Ordering::Acquire) {
                        prewarm_busy_retries_left -= 1;
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                    return Err(msg);
                }
                Err(archive::ChangeArchiveError::Other(msg)) => return Err(msg),
            }
        }
        for guard in archive_guards {
            guard();
        }
        if archived {
            self.workspace_lanes.forget(key);
            let mut turn = self.worker_turn();
            workers.event(WorkerEvent::Archived { key }, &mut turn);
        }
        if archived && self.model.selected.as_ref() == Some(key) {
            self.clear_archived_selection(key, workers);
        }
        if let Some(store) = self.presentation.get() {
            archive::sync_archived_layout(store, key.clone(), archived).map_err(|e| {
                format!("Registry change completed; local layout update failed: {e}")
            })?;
        }
        self.model.error = None;
        Ok(())
    }

    fn clear_archived_selection(&mut self, key: &WorkspaceKey, workers: &mut WorkspaceWorkers) {
        let _ = self.withdraw_workspace_bindings_with(workers, DetachReason::Navigate);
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
    fn run_host_agents(&self, action: HostAgentsAction) {
        let control = match self
            .daemons
            .pairing_control_at(&self.backend, &action.service)
        {
            Ok(control) => control.clone(),
            Err(error) => {
                let msg = error.to_owned();
                match action.request {
                    HostAgentsRequest::Get { reply }
                    | HostAgentsRequest::SessionAgentUpsert { reply, .. }
                    | HostAgentsRequest::SessionAgentRemove { reply, .. }
                    | HostAgentsRequest::SessionAgentProbe { reply, .. }
                    | HostAgentsRequest::AgentPresetUpsert { reply, .. }
                    | HostAgentsRequest::AgentPresetRemove { reply, .. }
                    | HostAgentsRequest::NamingUpdate { reply, .. }
                    | HostAgentsRequest::TerminalAgentUpsert { reply, .. }
                    | HostAgentsRequest::TerminalAgentRemove { reply, .. }
                    | HostAgentsRequest::TerminalAgentReorder { reply, .. }
                    | HostAgentsRequest::TerminalAgentProbe { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                }
                return;
            }
        };
        let service = action.service;
        async_runtime::spawn_blocking(move || match action.request {
            HostAgentsRequest::Get { reply } => {
                let _ = reply.try_send(control.host_agents_get(&service).map_err(detail));
            }
            HostAgentsRequest::SessionAgentUpsert { request, reply } => {
                let _ = reply.try_send(
                    control
                        .host_session_agent_upsert(&service, request)
                        .map_err(detail),
                );
            }
            HostAgentsRequest::SessionAgentRemove { id, reply } => {
                let _ = reply.try_send(
                    control
                        .host_session_agent_remove(&service, id)
                        .map_err(detail),
                );
            }
            HostAgentsRequest::SessionAgentProbe { id, reply } => {
                let _ = reply.try_send(
                    control
                        .host_session_agent_probe(&service, id)
                        .map_err(detail),
                );
            }
            HostAgentsRequest::AgentPresetUpsert { request, reply } => {
                let _ = reply.try_send(
                    control
                        .host_agent_preset_upsert(&service, request)
                        .map_err(detail),
                );
            }
            HostAgentsRequest::AgentPresetRemove { id, reply } => {
                let _ = reply.try_send(
                    control
                        .host_agent_preset_remove(&service, id)
                        .map_err(detail),
                );
            }
            HostAgentsRequest::NamingUpdate { request, reply } => {
                let _ = reply.try_send(
                    control
                        .host_naming_update(&service, request)
                        .map_err(detail),
                );
            }
            HostAgentsRequest::TerminalAgentUpsert { request, reply } => {
                let _ = reply.try_send(
                    control
                        .host_terminal_agent_upsert(&service, request)
                        .map_err(detail),
                );
            }
            HostAgentsRequest::TerminalAgentRemove { id, reply } => {
                let _ = reply.try_send(
                    control
                        .host_terminal_agent_remove(&service, id)
                        .map_err(detail),
                );
            }
            HostAgentsRequest::TerminalAgentReorder { request, reply } => {
                let _ = reply.try_send(
                    control
                        .host_terminal_agent_reorder(&service, request)
                        .map_err(detail),
                );
            }
            HostAgentsRequest::TerminalAgentProbe { id, reply } => {
                let _ = reply.try_send(
                    control
                        .host_terminal_agent_probe(&service, id)
                        .map_err(detail),
                );
            }
        });
    }
}

impl archive::ArchiveLease for RemoteWorkspace {
    type Lane = Requests;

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

    fn host_agents(&self, action: HostAgentsAction) {
        Worker::run_host_agents(self, action);
    }

    fn remove_project(&mut self, action: RemoveProject, workers: &mut WorkspaceWorkers) {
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
                    allow_stale_refresh: false,
                    reply: None,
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
        let control = match self.daemons.control_for_service(&self.backend, &service) {
            Ok(control) => control.clone(),
            Err(error) => {
                let _ = reply.try_send(Err(error.to_owned()));
                return;
            }
        };
        let stop = self.stop.clone();
        let on_refresh = self.daemons.registry_refresh_callback();
        let ui_wake = self.ui_wake.clone();
        async_runtime::spawn_blocking(move || {
            let outcome = (|| {
                let lane = control.registry_client_at(&service).map_err(detail)?;
                let mutation = match change {
                    HostChange::Name(name) => {
                        registry::set_host_name(lane.requests(), &service, version, name)
                            .map_err(|error| error.to_string())
                    }
                    HostChange::ProjectArchived { project, archived } => {
                        registry::set_project_archived(
                            lane.requests(),
                            &service,
                            project.as_path(),
                            version,
                            archived,
                        )
                        .map_err(|error| error.to_string())
                    }
                    HostChange::ProjectName { project, name } => lane
                        .registry_command(&Command::RenameProject {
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
                    if !matches!(&registry, Err(crate::ipc::RemoteError::Operation(error)) if error.code == ErrorCode::Busy)
                        || stop.load(Ordering::Acquire)
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                    registry = control.registry_snapshot_at(&service);
                }
                match registry {
                    Ok(registry) => {
                        on_refresh(service, registry);
                        ui_wake.notify_one();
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
        });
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
        let control = match self
            .daemons
            .pairing_control_at(&self.backend, &action.service)
        {
            Ok(control) => control.clone(),
            Err(error) => {
                let msg = error.to_owned();
                match action.request {
                    PairingRequest::Begin(reply) => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::Status(reply) => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::Decide { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::Cancel(reply) => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::Revoke { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::TransportsGet(reply) => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::TransportDirectSet { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::TransportUpsert { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::TransportUpdate { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::TransportRemove { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::HostUpdateStatus(reply) => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::HostUpdateCheck(reply) => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::HostUpdateApply { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                    PairingRequest::HostUpdateSetChannel { reply, .. } => {
                        let _ = reply.try_send(Err(msg));
                    }
                }
                return;
            }
        };
        let service = action.service;
        async_runtime::spawn_blocking(move || match action.request {
            PairingRequest::Begin(reply) => {
                let _ = reply.try_send(control.pairing_begin(&service).map_err(detail));
            }
            PairingRequest::Status(reply) => {
                let _ = reply.try_send(control.pairing_status(&service).map_err(detail));
            }
            PairingRequest::Decide {
                request_id,
                approve,
                reply,
            } => {
                let _ = reply.try_send(
                    control
                        .pairing_decide(&service, request_id, approve)
                        .map_err(detail),
                );
            }
            PairingRequest::Cancel(reply) => {
                let _ = reply.try_send(control.pairing_cancel(&service).map_err(detail));
            }
            PairingRequest::Revoke { device_id, reply } => {
                let _ = reply.try_send(control.pairing_revoke(&service, device_id).map_err(detail));
            }
            PairingRequest::TransportsGet(reply) => {
                let _ = reply.try_send(control.transports_get(&service).map_err(detail));
            }
            PairingRequest::TransportDirectSet { request, reply } => {
                let _ = reply.try_send(
                    control
                        .transport_direct_set(&service, request)
                        .map_err(detail),
                );
            }
            PairingRequest::TransportUpsert { request, reply } => {
                let _ = reply.try_send(control.transport_upsert(&service, request).map_err(detail));
            }
            PairingRequest::TransportUpdate { request, reply } => {
                let _ = reply.try_send(control.transport_update(&service, request).map_err(detail));
            }
            PairingRequest::TransportRemove { endpoint_id, reply } => {
                let _ = reply.try_send(
                    control
                        .transport_remove(&service, endpoint_id)
                        .map_err(detail),
                );
            }
            PairingRequest::HostUpdateStatus(reply) => {
                let _ = reply.try_send(control.host_update_status(&service).map_err(detail));
            }
            PairingRequest::HostUpdateCheck(reply) => {
                let _ = reply.try_send(control.host_update_check(&service).map_err(detail));
            }
            PairingRequest::HostUpdateApply { request, reply } => {
                let _ =
                    reply.try_send(control.host_update_apply(&service, request).map_err(detail));
            }
            PairingRequest::HostUpdateSetChannel { request, reply } => {
                let _ = reply.try_send(
                    control
                        .host_update_set_channel(&service, request)
                        .map_err(detail),
                );
            }
        });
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

    fn workspace_archive(&mut self, action: ArchiveAction, workers: &mut WorkspaceWorkers) {
        let ArchiveAction {
            request,
            service,
            change,
            allow_stale_refresh,
            reply,
        } = action;
        let service_live = self.current_registry(request, &service)
            || (!self.stop.load(Ordering::Acquire) && self.daemons.has_connected_service(&service));
        if !service_live {
            if let Some(reply) = reply {
                let _ = reply.try_send(Err("Host connection changed; try again".to_owned()));
            }
            return;
        }
        self.model.archive.scope = Some((request, service.clone()));
        self.model.archive.error = None;
        let mut change_result: Result<(), String> = Ok(());
        if let Some((key, version, archived)) = change
            && let Err(error) = self.change_workspace_archive(
                &service,
                &key,
                version,
                archived,
                allow_stale_refresh,
                workers,
            )
        {
            self.model.error = Some(error.clone());
            self.model.archive.error = Some(error.clone());
            change_result = Err(error);
        }
        let registry = match self.daemons.control_for_service(&self.backend, &service) {
            Ok(control) => {
                let mut result = control.registry_snapshot_at(&service);
                for _ in 0..4 {
                    if !matches!(&result, Err(crate::ipc::RemoteError::Operation(error)) if error.code == ErrorCode::Busy)
                        || !(self.current_registry(request, &service)
                            || self.daemons.has_connected_service(&service))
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
        if !(self.current_registry(request, &service)
            || self.daemons.has_connected_service(&service))
            || self.stop.load(Ordering::Acquire)
        {
            if let Some(reply) = reply {
                self.publish();
                let _ = reply.try_send(change_result);
            }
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
                    hosts.push(HostArchive {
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
        if let Some(reply) = reply {
            self.publish();
            let _ = reply.try_send(change_result);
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

        let result = registry::DraftCreation {
            service: &action.service,
            project: action.project.clone(),
            title: &action.title,
            worktree_base: action.worktree_base.clone(),
            placeholder_name: action.placeholder_name,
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
        let (request, service) = Capture::scope(capture);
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

fn detail(error: impl Display) -> String {
    error.to_string()
}
