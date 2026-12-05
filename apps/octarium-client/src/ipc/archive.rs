//! Adapt the typed registry calls for the app's archive and settings flows.
use octarium_api::{ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use octarium_client_workspace::registry_archive::{ArchiveLane, ArchiveLease};
use octarium_client_workspace::registry_exchange as registry;
use octarium_domain::workspace::{ProjectId, WorkspaceDefinition};

use super::remote::{RemoteClient, RemoteError};

impl RemoteClient {
    pub(crate) fn workspace_archives(
        &self,
    ) -> Result<(RegistryVersion, Vec<WorkspaceDefinition>), String> {
        let response = registry::archives(&self.requests).map_err(registry_error)?;
        let rows = response
            .workspaces
            .iter()
            .map(|row| row.to_api())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        Ok((
            RegistryVersion {
                generation: response.version.generation,
                revision: response.version.revision,
            },
            rows,
        ))
    }

    pub(crate) fn set_host_name(
        &self,
        service: &ServiceId,
        version: RegistryVersion,
        name: String,
    ) -> Result<(), String> {
        registry::set_host_name(&self.requests, service, version, name).map_err(registry_error)
    }

    pub(crate) fn set_project_archived(
        &self,
        service: &ServiceId,
        project: &ProjectId,
        version: RegistryVersion,
        archived: bool,
    ) -> Result<(), String> {
        registry::set_project_archived(
            &self.requests,
            service,
            project.as_path(),
            version,
            archived,
        )
        .map_err(registry_error)
    }

    pub(crate) fn remove_project(
        &self,
        service: &ServiceId,
        project: &ProjectId,
        version: RegistryVersion,
    ) -> Result<(), String> {
        registry::remove_project(&self.requests, service, project.as_path(), version)
            .map_err(registry_error)
    }

    pub(crate) fn set_workspace_archived(
        &self,
        service: &ServiceId,
        key: &WorkspaceKey,
        version: RegistryVersion,
        archived: bool,
    ) -> Result<(), String> {
        registry::set_workspace_archived(&self.requests, service, key, version, archived)
            .map_err(registry_error)
    }
}

fn registry_error(error: octarium_client_ipc::request::RequestError) -> String {
    RemoteError::from(error).to_string()
}

impl ArchiveLane for RemoteClient {
    fn archives(&self) -> Result<(RegistryVersion, Vec<WorkspaceDefinition>), String> {
        self.workspace_archives()
    }

    fn change_archive(
        &self,
        service: &ServiceId,
        key: &WorkspaceKey,
        version: RegistryVersion,
        archived: bool,
    ) -> Result<(), String> {
        self.set_workspace_archived(service, key, version, archived)
    }

    fn remove_project(
        &self,
        service: &ServiceId,
        project: &ProjectId,
        version: RegistryVersion,
    ) -> Result<(), String> {
        Self::remove_project(self, service, project, version)
    }
}

impl ArchiveLease for super::RemoteWorkspace {
    type Lane = RemoteClient;

    fn archive_lane(&self) -> &Self::Lane {
        self.archive_client()
    }

    fn mark_archived(&self) {
        Self::mark_archived(self);
    }
}
