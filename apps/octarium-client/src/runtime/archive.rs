//! Background archive management for the authenticated daemon registry.
use octarium_api::snapshots::RegistryVersion;
use octarium_domain::workspace::{ProjectId, WorkspaceDefinition};
pub(crate) use octarium_ui_runtime::snapshot::{ArchiveView, HostChange, RemoveProject};
use octarium_ui_workspace::registry::archive::{self as registry_archive, ProjectRemoval};

use super::*;

pub(super) struct Action {
    request: u64,
    service: ServiceId,
    change: Option<(WorkspaceKey, RegistryVersion, bool)>,
}

pub(crate) type HostReply = std::sync::mpsc::Receiver<Result<(), String>>;
pub(crate) type LocalTlsReply = std::sync::mpsc::Receiver<Result<bool, String>>;

pub(super) struct LocalTlsAction {
    service: ServiceId,
    enabled: Option<bool>,
    reply: std::sync::mpsc::SyncSender<Result<bool, String>>,
}

pub(super) struct HostAction {
    service: ServiceId,
    version: RegistryVersion,
    change: HostChange,
    reply: std::sync::mpsc::SyncSender<Result<(), String>>,
}

impl Connection {
    pub(crate) fn remove_project(&self, action: RemoveProject) -> Result<(), String> {
        self.panes
            .try_send(PaneIntent::new(action, |action, worker| {
                worker.remove_project(action)
            }))
            .map_err(|_| "Unable to queue project removal".into())
    }

    pub(crate) fn change_host(
        &self,
        service: ServiceId,
        version: RegistryVersion,
        change: HostChange,
    ) -> Result<HostReply, String> {
        let (reply, receiver) = std::sync::mpsc::sync_channel(1);
        self.panes
            .try_send(PaneIntent::new(
                HostAction {
                    service,
                    version,
                    change,
                    reply,
                },
                |action, worker| worker.change_host(action),
            ))
            .map_err(|_| "Unable to queue the host change".to_owned())?;
        self.wake_worker();
        Ok(receiver)
    }

    pub(crate) fn local_tls(
        &self,
        service: ServiceId,
        enabled: Option<bool>,
    ) -> Result<LocalTlsReply, String> {
        let (reply, receiver) = std::sync::mpsc::sync_channel(1);
        self.panes
            .try_send(PaneIntent::new(
                LocalTlsAction {
                    service,
                    enabled,
                    reply,
                },
                |action, worker| worker.local_tls(action),
            ))
            .map_err(|_| "Unable to queue secure listener settings".to_owned())?;
        self.wake_worker();
        Ok(receiver)
    }

    pub(crate) fn install_presentation_store(&self, store: octarium_ui_store::ClientStore) {
        let _ = self.presentation.set(store);
    }

    pub(crate) fn workspace_archive(
        &self,
        request: u64,
        service: ServiceId,
        change: Option<(WorkspaceKey, RegistryVersion, bool)>,
    ) -> Result<(), String> {
        self.panes
            .try_send(PaneIntent::new(
                Action {
                    request,
                    service,
                    change,
                },
                |action, worker| worker.workspace_archive(action),
            ))
            .map_err(|_| "Unable to queue workspace archive operation".into())
    }
}

impl Worker {
    pub(super) fn remove_project(&mut self, action: RemoveProject) {
        let RemoveProject {
            request,
            service,
            project,
            version,
        } = action;
        if !self.current_registry(request, &service) {
            return;
        }
        let result = self.remove_project_inner(&service, &project, version);
        self.model.error = result.err();
        self.refresh_registry(request, &service);
        if self
            .model
            .archive
            .scope
            .as_ref()
            .is_some_and(|(_, owner)| owner == &service)
        {
            self.workspace_archive(Action {
                request,
                service,
                change: None,
            });
        }
        self.publish();
    }

    fn remove_project_inner(
        &mut self,
        service: &ServiceId,
        project: &ProjectId,
        version: RegistryVersion,
    ) -> Result<(), String> {
        use octarium_ui_store::{FlushOutcome, Patch, Selector};
        let control = self.daemons.control_for_service(&self.backend, service)?;
        let registry = control.registry_snapshot_at(service).map_err(detail)?;
        let lane = control.registry_client_at(service).map_err(detail)?;
        let removal = ProjectRemoval::prepare(lane, registry, service, project, version)?;
        let mut guards = Vec::new();
        for key in removal.keys() {
            guards.extend(self.features.prepare_workspace_archive(key)?);
        }
        if let Some(store) = self.presentation.get()
            && !matches!(
                store.flush(Duration::from_secs(2)),
                FlushOutcome::Durable { .. }
            )
        {
            return Err("Unable to save client state before removing the project".into());
        }
        let (keys, selected) =
            removal.commit(&self.workspace_lanes, lane, self.model.selected.as_ref())?;
        for guard in guards {
            guard.commit();
        }
        for key in &keys {
            self.workspace_lanes.forget(key);
            let scope_healthy = self.scope_healthy();
            let mut ctx = octarium_ui_runtime::feature::PollContext {
                now: Instant::now(),
                stopping: self.stop.load(Ordering::Acquire),
                active_request: self.model.request,
                current_request: &self.request,
                scope_healthy,
                tasks: &mut self.tasks,
                ui_wake: &self.ui_wake,
            };
            self.features.notify_workspace_archived(key, &mut ctx);
        }
        if let Some(key) = selected {
            self.clear_archived_selection(&key);
        }
        if let Some(store) = self.presentation.get() {
            for key in keys {
                let epoch = store.read(&Selector::layout(key.clone())).value.epoch;
                store
                    .submit(Patch::ClearWorkspaceReferences {
                        workspace: key,
                        epoch,
                    })
                    .map_err(detail)?;
            }
        }
        Ok(())
    }

    pub(super) fn change_host(&mut self, action: HostAction) {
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
                HostChange::Name(name) => lane.set_host_name(&service, version, name),
                HostChange::ProjectArchived { project, archived } => {
                    lane.set_project_archived(&service, &project, version, archived)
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
            // Refresh the exact host even after stale or ambiguous outcomes. Never replay a write.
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

    pub(super) fn local_tls(&self, action: LocalTlsAction) {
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

    pub(super) fn workspace_archive(&mut self, action: Action) {
        let Action {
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
            && let Err(error) = self.change_workspace_archive(&service, &key, version, archived)
        {
            self.model.error = Some(error.clone());
            self.model.archive.error = Some(error);
        }
        // The mutation is never replayed. Re-read both lists, including when
        // opening the manager after an ambiguous result or a stale revision.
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
        match self.read_workspace_archives(&service) {
            Ok((version, rows)) => {
                self.model.archive.version = Some(version);
                self.model.archive.rows = rows;
            }
            Err(error) => {
                self.model.archive.version = None;
                self.model.archive.rows.clear();
                self.model.archive.error = Some(error);
            }
        }
    }

    fn read_workspace_archives(
        &self,
        service: &ServiceId,
    ) -> Result<(RegistryVersion, Vec<WorkspaceDefinition>), String> {
        let control = self.daemons.control_for_service(&self.backend, service)?;
        control
            .registry_client_at(service)
            .map_err(detail)?
            .workspace_archives()
    }

    fn change_workspace_archive(
        &mut self,
        service: &ServiceId,
        key: &WorkspaceKey,
        version: RegistryVersion,
        archived: bool,
    ) -> Result<(), String> {
        let control = self.daemons.control_for_service(&self.backend, service)?;
        let lane = control.registry_client_at(service).map_err(detail)?;
        let archive_guards = if archived {
            self.features.prepare_workspace_archive(key)?
        } else {
            Vec::new()
        };
        registry_archive::change_archive(
            &self.workspace_lanes,
            lane,
            service,
            key,
            version,
            archived,
        )?;
        for guard in archive_guards {
            guard.commit();
        }
        if archived {
            self.workspace_lanes.forget(key);
            let scope_healthy = self.scope_healthy();
            let mut ctx = octarium_ui_runtime::feature::PollContext {
                now: Instant::now(),
                stopping: self.stop.load(Ordering::Acquire),
                active_request: self.model.request,
                current_request: &self.request,
                scope_healthy,
                tasks: &mut self.tasks,
                ui_wake: &self.ui_wake,
            };
            self.features.notify_workspace_archived(key, &mut ctx);
        }
        if archived && self.model.selected.as_ref() == Some(key) {
            self.clear_archived_selection(key);
        }
        // The daemon has already confirmed the change. Fence outstanding layout captures
        // independently of whether this workspace happened to be selected in a window.
        if let Some(store) = self.presentation.get() {
            use octarium_ui_store::{Patch, Selector};
            let epoch = store.read(&Selector::layout(key.clone())).value.epoch;
            let patch = if archived {
                Patch::ClearWorkspaceReferences {
                    workspace: key.clone(),
                    epoch,
                }
            } else {
                Patch::EnableWorkspaceLayout {
                    workspace: key.clone(),
                    epoch,
                }
            };
            store.submit(patch).map_err(|e| {
                format!("Registry change completed; local layout update failed: {e}")
            })?;
        }
        self.model.error = None;
        Ok(())
    }
    fn clear_archived_selection(&mut self, key: &WorkspaceKey) {
        let _ =
            self.withdraw_workspace_bindings(octarium_ui_runtime::scope::DetachReason::Navigate);
        if let Some(mut observation) = self.observation.take() {
            observation.observer.withdraw();
        }
        self.has_observed_content = false;
        self.model.archive.deselected = Some(key.clone());
        self.model.selected = None;
        self.model.service = None;
        self.model.status = Status::SelectWorkspace;
        let scope_healthy = self.scope_healthy();
        let mut ctx = octarium_ui_runtime::feature::PollContext {
            now: Instant::now(),
            stopping: self.stop.load(Ordering::Acquire),
            active_request: self.model.request,
            current_request: &self.request,
            scope_healthy,
            tasks: &mut self.tasks,
            ui_wake: &self.ui_wake,
        };
        self.features.notify_workspace_archived(key, &mut ctx);
    }
}

fn detail(error: impl std::fmt::Display) -> String {
    error.to_string()
}
