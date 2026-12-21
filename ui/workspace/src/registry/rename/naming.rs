//! Proof and publication rules for captured registry renames.
use octarium_api::{CommandResult, ErrorCode, ServiceId, WorkspaceKey, snapshots::RegistryVersion};
use octarium_domain::workspace::{ProjectId, WorkspaceNameProvenance, WorkspaceNaming};

pub enum Target<'a> {
    Workspace {
        key: &'a WorkspaceKey,
        naming: &'a WorkspaceNaming,
    },
    Project {
        id: &'a ProjectId,
        version: &'a RegistryVersion,
    },
}

pub enum AppliedRename<'a> {
    Workspace(WorkspaceRename<'a>),
    Project(ProjectRename<'a>),
}

impl Target<'_> {
    pub fn verify<'a>(
        self,
        service: &'a ServiceId,
        name: &str,
        reply: &'a CommandResult,
    ) -> Option<AppliedRename<'a>> {
        match (self, reply) {
            (
                Self::Workspace {
                    key,
                    naming: original,
                },
                CommandResult::WorkspaceRenamed {
                    workspace,
                    name: received,
                    naming,
                    revision,
                },
            ) if workspace == key
                && received == name
                && Some(naming.revision) == original.revision.checked_add(1)
                && naming.auto_name_settled
                && naming.provenance == WorkspaceNameProvenance::User
                && *revision >= naming.revision =>
            {
                Some(AppliedRename::Workspace(WorkspaceRename {
                    service,
                    key: workspace,
                    name: received,
                    naming,
                }))
            }
            (
                Self::Project { id, version },
                CommandResult::ProjectRenamed {
                    backend,
                    project,
                    generation,
                    revision,
                    name: received,
                },
            ) if backend == &service.backend
                && project == id
                && generation == &version.generation
                && Some(*revision) == version.revision.checked_add(1)
                && received == name =>
            {
                Some(AppliedRename::Project(ProjectRename {
                    service,
                    id: project,
                    generation,
                    revision: *revision,
                    name: received,
                }))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy)]
pub struct WorkspaceRename<'a> {
    service: &'a ServiceId,
    key: &'a WorkspaceKey,
    name: &'a str,
    naming: &'a WorkspaceNaming,
}

impl<'a> WorkspaceRename<'a> {
    pub fn key(&self) -> &'a WorkspaceKey {
        self.key
    }

    /// Apply only to the captured service's row at an equal or older naming revision.
    pub fn patch(
        self,
        observed_service: Option<&ServiceId>,
        title: &mut String,
        naming: &mut Option<WorkspaceNaming>,
    ) {
        if observed_service == Some(self.service)
            && naming
                .as_ref()
                .is_some_and(|current| current.revision <= self.naming.revision)
        {
            self.name.clone_into(title);
            *naming = Some(self.naming.clone());
        }
    }
}

pub struct ProjectRename<'a> {
    service: &'a ServiceId,
    id: &'a ProjectId,
    generation: &'a str,
    revision: u64,
    name: &'a str,
}

impl ProjectRename<'_> {
    pub fn covered_by<'a>(
        &self,
        observed_service: Option<&ServiceId>,
        rows: impl IntoIterator<Item = (&'a ProjectId, Option<&'a RegistryVersion>, &'a str)>,
    ) -> bool {
        if observed_service != Some(self.service) {
            return false;
        }
        let mut matching = rows.into_iter().filter(|(id, _, _)| *id == self.id);
        matching.next().is_some_and(|(_, version, title)| {
            version.is_some_and(|version| {
                version.generation == self.generation
                    && (version.revision > self.revision
                        || (version.revision == self.revision && title == self.name))
            })
        }) && matching.next().is_none()
    }
}

pub fn project_failure_needs_readback(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::StaleRevision | ErrorCode::StaleService | ErrorCode::NotFound
    )
}
