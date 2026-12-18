//! Registry operations bound to the daemon that authorized the original intent.
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, TryRecvError},
};

use octarium_api::{
    BackendId, ServiceId, WorkspaceKey,
    git::GitBranch,
    snapshots::{ProjectAgentSettings, RegistrySnapshot},
};
use octarium_domain::workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId};

pub mod archive;
mod exchange;
pub mod rename;
mod rows;

pub use rows::{ProjectRow, WorkspaceRow, active_projects, project_registry_rows};

pub use exchange::{
    RegistryCommand, archives, authority, project_branches, project_settings,
    register_project_on_lane, register_workspace, remove_project, select_project_agent,
    set_host_name, set_project_archived, set_workspace_archived, snapshot, snapshot_async,
    validate_project,
};

/// Keeps an original registration pending until its project is published by
/// the registry that admitted it.
pub struct ProjectRegistration {
    receipt: Receiver<Result<ProjectId, String>>,
    added: Option<ProjectId>,
}

impl ProjectRegistration {
    pub fn new(receipt: Receiver<Result<ProjectId, String>>) -> Self {
        Self {
            receipt,
            added: None,
        }
    }

    pub fn poll(
        &mut self,
        published: impl FnOnce(&ProjectId) -> bool,
    ) -> Result<Option<ProjectId>, String> {
        if self.added.is_none() {
            match self.receipt.try_recv() {
                Ok(result) => self.added = Some(result?),
                Err(TryRecvError::Empty) => return Ok(None),
                Err(TryRecvError::Disconnected) => {
                    return Err("Project registration unavailable".into());
                }
            }
        }
        Ok(self
            .added
            .as_ref()
            .filter(|project| published(project))
            .cloned())
    }
}

/// The app resolves the host. These exchanges use its captured registry lane.
pub trait RegistryTransport {
    fn snapshot(&self, service: &ServiceId) -> Result<RegistrySnapshot, String>;
    fn validate_project(&self, service: &ServiceId, root: &Path)
    -> Result<ProjectMetadata, String>;
    fn register_project(
        &self,
        service: &ServiceId,
        root: &Path,
        metadata: ProjectMetadata,
    ) -> Result<ProjectMetadata, String>;
    fn register_workspace(
        &self,
        service: &ServiceId,
        definition: &WorkspaceDefinition,
        worktree_base: Option<String>,
    ) -> Result<WorkspaceKey, String>;
    fn draft_settings(
        &self,
        service: &ServiceId,
        project: &Path,
        agent: Option<String>,
    ) -> Result<ProjectAgentSettings, String>;
    fn project_branches(
        &self,
        service: &ServiceId,
        project: &ProjectId,
    ) -> Result<Vec<GitBranch>, String>;
}

pub fn current(
    original_request: u64,
    admitted_request: u64,
    matches_projection: bool,
    connected: bool,
    same_daemon: impl FnOnce() -> bool,
) -> bool {
    admitted_request == original_request && (matches_projection || (connected && same_daemon()))
}

pub fn register_project(
    transport: &impl RegistryTransport,
    service: &ServiceId,
    root: &Path,
    admitted: impl FnOnce() -> bool,
) -> Result<(ProjectMetadata, RegistrySnapshot), String> {
    let validated = transport.validate_project(service, root)?;
    if !admitted() {
        return Err("The project registry changed before registration".into());
    }
    let project = transport.register_project(service, root, validated)?;
    let snapshot = transport.snapshot(service)?;
    Ok((project, snapshot))
}

pub struct DraftCreation<'a> {
    pub service: &'a ServiceId,
    pub project: ProjectId,
    pub title: &'a str,
    pub worktree_base: Option<String>,
}

impl DraftCreation<'_> {
    pub fn execute<'a, 't, T: RegistryTransport + 't>(
        self,
        admitted: bool,
        projects: impl IntoIterator<Item = (&'a ProjectId, bool)>,
        workspaces: impl IntoIterator<Item = (&'a ProjectId, &'a str)>,
        transport: impl FnOnce(&ServiceId) -> Result<&'t T, &'t str>,
    ) -> Result<(WorkspaceKey, ProjectId), String> {
        if !admitted
            || !projects
                .into_iter()
                .any(|(id, archived)| !archived && id == &self.project)
        {
            return Err("The project registry changed before workspace creation".into());
        }
        let _ = workspaces;
        let transport = transport(self.service)?;
        create_workspace(
            transport,
            self.service,
            self.project.clone(),
            self.title,
            self.worktree_base,
        )
    }
}

fn create_workspace(
    transport: &impl RegistryTransport,
    service: &ServiceId,
    project: ProjectId,
    title: &str,
    worktree_base: Option<String>,
) -> Result<(WorkspaceKey, ProjectId), String> {
    let definition = WorkspaceDefinition {
        id: WorkspaceId::new(),
        project_id: project.clone(),
        checkout: None,
        name: title.to_owned(),
        session_ids: Vec::new(),
    };
    let isolated = worktree_base.is_some();
    let key = match transport.register_workspace(service, &definition, worktree_base) {
        Ok(key) => key,
        Err(error) => {
            // Reconcile the exact generated identity on the original lane.
            let committed = transport.snapshot(service).ok().is_some_and(|registry| {
                registry.workspaces.iter().any(|row| {
                    row.id == definition.id
                        && row.project_id == project
                        && row.checkout.is_some() == isolated
                })
            });
            if !committed {
                return Err(error);
            }
            WorkspaceKey {
                backend: service.backend.clone(),
                workspace: definition.id,
            }
        }
    };
    Ok((key, project))
}

/// Fence discovery against both navigation and the project/agent choice.
pub struct DraftSettings {
    pub backend: BackendId,
    pub service: ServiceId,
    pub request: u64,
    pub project: PathBuf,
    pub agent: Option<String>,
}

#[derive(Clone)]
pub struct DraftSettingsReceipt {
    pub backend: BackendId,
    pub service: ServiceId,
    pub request: u64,
    pub project: PathBuf,
    pub agent: Option<String>,
    pub result: Result<ProjectAgentSettings, String>,
}

impl DraftSettings {
    pub fn read(self, transport: Result<&impl RegistryTransport, String>) -> DraftSettingsReceipt {
        let result = transport.and_then(|transport| {
            transport.draft_settings(&self.service, &self.project, self.agent.clone())
        });
        self.receipt(result)
    }

    pub fn receipt(self, result: Result<ProjectAgentSettings, String>) -> DraftSettingsReceipt {
        let Self {
            backend,
            service,
            request,
            project,
            agent,
        } = self;
        DraftSettingsReceipt {
            backend,
            service,
            request,
            project,
            agent,
            result,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorktreeSource {
    pub request: u64,
    pub service: ServiceId,
    pub project: ProjectId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorktreeBranch {
    pub name: String,
    pub oid: String,
    pub current: bool,
}

impl WorktreeSource {
    pub fn read(
        &self,
        transport: &impl RegistryTransport,
        admitted_request: u64,
        stopped: bool,
    ) -> Result<Vec<WorktreeBranch>, String> {
        if admitted_request != self.request || stopped {
            return Err("The source project changed before the Git request".into());
        }
        transport
            .project_branches(&self.service, &self.project)
            .map(|branches| {
                branches
                    .into_iter()
                    .filter_map(|branch| {
                        let name = branch.reference.strip_prefix("refs/heads/")?;
                        (!branch.remote && branch.symbolic_target.is_none()).then(|| {
                            WorktreeBranch {
                                name: name.into(),
                                oid: branch.oid,
                                current: branch.current,
                            }
                        })
                    })
                    .collect()
            })
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, path::Path};

    use super::*;

    struct RecordingTransport {
        registered: RefCell<Vec<WorkspaceDefinition>>,
    }

    impl RegistryTransport for RecordingTransport {
        fn snapshot(&self, _service: &ServiceId) -> Result<RegistrySnapshot, String> {
            Err("unexpected snapshot".into())
        }
        fn validate_project(
            &self,
            _service: &ServiceId,
            _root: &Path,
        ) -> Result<ProjectMetadata, String> {
            Err("unexpected validate_project".into())
        }
        fn register_project(
            &self,
            _service: &ServiceId,
            _root: &Path,
            _metadata: ProjectMetadata,
        ) -> Result<ProjectMetadata, String> {
            Err("unexpected register_project".into())
        }
        fn register_workspace(
            &self,
            service: &ServiceId,
            definition: &WorkspaceDefinition,
            _worktree_base: Option<String>,
        ) -> Result<WorkspaceKey, String> {
            self.registered.borrow_mut().push(definition.clone());
            Ok(WorkspaceKey {
                backend: service.backend.clone(),
                workspace: definition.id.clone(),
            })
        }
        fn draft_settings(
            &self,
            _service: &ServiceId,
            _project: &Path,
            _agent: Option<String>,
        ) -> Result<ProjectAgentSettings, String> {
            Err("unexpected draft_settings".into())
        }
        fn project_branches(
            &self,
            _service: &ServiceId,
            _project: &ProjectId,
        ) -> Result<Vec<GitBranch>, String> {
            Err("unexpected project_branches".into())
        }
    }

    #[test]
    fn draft_creation_keeps_default_title_and_assigns_unique_ids() {
        let service = ServiceId {
            backend: BackendId::parse("local").unwrap(),
            epoch: 1,
        };
        let project = ProjectId::from_persisted_path(Path::new("/tmp/project")).unwrap();
        let transport = RecordingTransport {
            registered: RefCell::new(Vec::new()),
        };

        let (first_key, _) = DraftCreation {
            service: &service,
            project: project.clone(),
            title: "New workspace",
            worktree_base: None,
        }
        .execute(
            true,
            [(&project, false)],
            [(&project, "New workspace")],
            |_| Ok(&transport),
        )
        .unwrap();

        let (second_key, _) = DraftCreation {
            service: &service,
            project: project.clone(),
            title: "New workspace",
            worktree_base: None,
        }
        .execute(
            true,
            [(&project, false)],
            [(&project, "New workspace"), (&project, "New workspace")],
            |_| Ok(&transport),
        )
        .unwrap();

        assert_ne!(first_key, second_key);
        let registered = transport.registered.borrow();
        assert_eq!(registered.len(), 2);
        assert_eq!(registered[0].name, "New workspace");
        assert_eq!(registered[1].name, "New workspace");
        assert_ne!(registered[0].id, registered[1].id);
    }
}
