//! Archive and removal use the original registry version and daemon lane.
use octarium_api::{
    ServiceId, WorkspaceKey,
    snapshots::{RegistrySnapshot, RegistryVersion},
};
use octarium_domain::workspace::{ProjectId, WorkspaceDefinition};
use octarium_ui_core::ipc::request::Requests;

use crate::{WorkspaceLease, WorkspaceOwner, registry};

pub trait ArchiveLane {
    fn archives(&self) -> Result<(RegistryVersion, Vec<WorkspaceDefinition>), String>;
    fn change_archive(
        &self,
        service: &ServiceId,
        key: &WorkspaceKey,
        version: RegistryVersion,
        archived: bool,
    ) -> Result<(), String>;
    fn remove_project(
        &self,
        service: &ServiceId,
        project: &ProjectId,
        version: RegistryVersion,
    ) -> Result<(), String>;
}

pub trait ArchiveLease: WorkspaceLease {
    type Lane: ArchiveLane;

    fn archive_lane(&self) -> &Self::Lane;
    fn mark_archived(&self);
}

pub fn change_archive<W: ArchiveLease>(
    owner: &WorkspaceOwner<W>,
    control: &W::Lane,
    service: &ServiceId,
    key: &WorkspaceKey,
    version: RegistryVersion,
    archived: bool,
) -> Result<(), String> {
    if archived && let Some(workspace) = owner.live_for_daemon(key, service) {
        workspace
            .archive_lane()
            .change_archive(service, key, version, true)?;
        workspace.mark_archived();
        Ok(())
    } else {
        control.change_archive(service, key, version, archived)
    }
}

pub struct ProjectRemoval<'a> {
    service: &'a ServiceId,
    project: &'a ProjectId,
    version: RegistryVersion,
    keys: Vec<WorkspaceKey>,
}

impl<'a> ProjectRemoval<'a> {
    pub fn prepare(
        control: &impl ArchiveLane,
        registry: RegistrySnapshot,
        service: &'a ServiceId,
        project: &'a ProjectId,
        version: RegistryVersion,
    ) -> Result<Self, String> {
        let stale = || "The project registry changed; refresh and try again".to_owned();
        if registry.version.as_ref() != Some(&version) {
            return Err(stale());
        }
        let (archive_version, archives) = control.archives()?;
        if archive_version != version {
            return Err(stale());
        }
        let keys = registry
            .workspaces
            .into_iter()
            .chain(archives)
            .filter(|row| &row.project_id == project)
            .map(|row| WorkspaceKey {
                backend: service.backend.clone(),
                workspace: row.id,
            })
            .collect();
        Ok(Self {
            service,
            project,
            version,
            keys,
        })
    }

    pub fn keys(&self) -> &[WorkspaceKey] {
        &self.keys
    }

    pub fn commit<W: ArchiveLease>(
        self,
        owner: &WorkspaceOwner<W>,
        control: &W::Lane,
        selected: Option<&WorkspaceKey>,
    ) -> Result<(Vec<WorkspaceKey>, Option<WorkspaceKey>), String> {
        let selected = selected.filter(|key| self.keys.contains(key)).cloned();
        let lease = selected
            .as_ref()
            .and_then(|key| owner.live_for_daemon(key, self.service));
        let lane = lease
            .as_ref()
            .map_or(control, |workspace| workspace.archive_lane());
        lane.remove_project(self.service, self.project, self.version)?;
        Ok((self.keys, selected))
    }
}

impl ArchiveLane for Requests {
    fn archives(&self) -> Result<(RegistryVersion, Vec<WorkspaceDefinition>), String> {
        let response = registry::archives(self).map_err(|error| error.to_string())?;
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

    fn change_archive(
        &self,
        service: &ServiceId,
        key: &WorkspaceKey,
        version: RegistryVersion,
        archived: bool,
    ) -> Result<(), String> {
        registry::set_workspace_archived(self, service, key, version, archived)
            .map_err(|error| error.to_string())
    }

    fn remove_project(
        &self,
        service: &ServiceId,
        project: &ProjectId,
        version: RegistryVersion,
    ) -> Result<(), String> {
        registry::remove_project(self, service, project.as_path(), version)
            .map_err(|error| error.to_string())
    }
}

pub fn flush_before_project_removal(
    store: &octarium_ui_core::store::ClientStore,
) -> Result<(), String> {
    use octarium_ui_core::store::FlushOutcome;
    if !matches!(
        store.flush(std::time::Duration::from_secs(2)),
        FlushOutcome::Durable { .. }
    ) {
        return Err("Unable to save client state before removing the project".into());
    }
    Ok(())
}

pub fn sync_archived_layout(
    store: &octarium_ui_core::store::ClientStore,
    workspace: WorkspaceKey,
    archived: bool,
) -> Result<(), String> {
    use octarium_ui_core::store::{Patch, Selector};
    let epoch = store.read(&Selector::layout(workspace.clone())).value.epoch;
    let patch = if archived {
        Patch::ClearWorkspaceReferences { workspace, epoch }
    } else {
        Patch::EnableWorkspaceLayout { workspace, epoch }
    };
    store
        .submit(patch)
        .map(|_| ())
        .map_err(|error| error.to_string())
}
