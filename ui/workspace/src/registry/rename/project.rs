//! Registry actions against a captured project, independent of selected workspace.
use octarium_api::{Command, ServiceId, snapshots::RegistryVersion};
use octarium_domain::workspace::ProjectId;

use super::validate_registry_name;
use crate::registry::ProjectRow;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectCapture {
    pub request: u64,
    pub service: ServiceId,
    pub project: ProjectId,
    pub title: String,
    pub version: RegistryVersion,
}

impl ProjectCapture {
    pub fn current(&self, matches_registry: bool, projects: &[ProjectRow]) -> bool {
        let mut matching = projects.iter().filter(|row| row.id == self.project);
        matches_registry
            && matching.next().is_some_and(|row| {
                row.title == self.title && row.version.as_ref() == Some(&self.version)
            })
            && matching.next().is_none()
    }
}

impl ProjectCapture {
    pub fn rename(
        &self,
        registry_matches: bool,
        rows: &[ProjectRow],
        name: &str,
    ) -> Result<Command, String> {
        if !self.current(registry_matches, rows) {
            return Err("The captured project changed; reopen Rename".into());
        }
        validate_registry_name(name).map_err(|e| e.to_string())?;
        Ok(Command::RenameProject {
            backend: self.service.backend.clone(),
            project: self.project.clone(),
            expected_generation: self.version.generation.clone(),
            expected_revision: self.version.revision,
            name: name.into(),
        })
    }
}
