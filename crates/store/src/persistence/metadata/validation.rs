use std::{collections::HashSet, fmt};

use octarium_client_store::dock::{
    RestoredTabDescriptor, WorkspaceSnapshot, WorkspaceSnapshotAdapter,
};
use octarium_domain::{
    SessionId,
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId, WorkspaceTabKey},
};
use serde_json::Value;

use super::schema::{METADATA_VERSION, UiStateV3};

pub(in crate::persistence) const MAX_PROJECTS: usize = 16;
pub(in crate::persistence) const MAX_WORKSPACES: usize = 16;
pub(in crate::persistence) const MAX_NAME_BYTES: usize = 256;
pub(in crate::persistence) const MAX_DESCRIPTION_BYTES: usize = 4096;
pub(in crate::persistence) const MAX_SESSIONS_PER_WORKSPACE: usize = 512;

impl UiStateV3 {
    /// Validate a complete candidate before publishing any registry mutation.
    fn change<T>(
        &mut self,
        change: impl FnOnce(&mut Self) -> Result<T, MetadataValidationError>,
    ) -> Result<T, MetadataValidationError> {
        self.validate()?;
        let mut candidate = self.clone();
        let result = change(&mut candidate)?;
        candidate.validate()?;
        *self = candidate;
        Ok(result)
    }

    /// Register a project root. Workspaces are registered separately by the
    /// guided creation page, so no implicit "Default" row is written here.
    pub fn register_project(
        &mut self,
        project: ProjectMetadata,
    ) -> Result<(), MetadataValidationError> {
        self.change(|candidate| candidate.register_project_inner(project))
    }
    pub fn update_project(
        &mut self,
        project_id: &ProjectId,
        display_name: String,
        description: Option<String>,
    ) -> Result<(), MetadataValidationError> {
        self.change(|candidate| {
            candidate.update_project_inner(project_id, display_name, description)
        })
    }
    pub fn create_workspace(
        &mut self,
        project_id: &ProjectId,
        name: String,
    ) -> Result<WorkspaceId, MetadataValidationError> {
        self.change(|candidate| candidate.create_workspace_inner(project_id, name))
    }
    pub fn rename_workspace(
        &mut self,
        id: &WorkspaceId,
        name: String,
    ) -> Result<(), MetadataValidationError> {
        self.change(|candidate| candidate.rename_workspace_inner(id, name))
    }
    pub fn remove_workspace(&mut self, id: &WorkspaceId) -> Result<(), MetadataValidationError> {
        self.change(|candidate| candidate.remove_workspace_inner(id))
    }
    pub fn remove_project(&mut self, id: &ProjectId) -> Result<(), MetadataValidationError> {
        self.change(|candidate| candidate.remove_project_inner(id))
    }
    /// Forget the project and all its workspaces in one validated metadata change.
    /// Files and Pi session storage are outside this document.
    pub fn remove_project_with_workspaces(
        &mut self,
        id: &ProjectId,
    ) -> Result<(), MetadataValidationError> {
        self.change(|candidate| {
            if !candidate.projects.contains_key(id) {
                return Err(MetadataValidationError::InvalidProject);
            }
            let ids: Vec<_> = candidate
                .workspace_order
                .iter()
                .filter(|workspace| {
                    candidate
                        .workspaces
                        .get(*workspace)
                        .is_some_and(|w| &w.project_id == id)
                })
                .cloned()
                .collect();
            for workspace in ids {
                candidate.remove_workspace_inner(&workspace)?;
            }
            candidate.remove_project_inner(id)
        })
    }
    pub fn assign_session(
        &mut self,
        id: &WorkspaceId,
        session_id: SessionId,
    ) -> Result<(), MetadataValidationError> {
        self.change(|candidate| candidate.assign_session_inner(id, session_id))
    }
    pub fn update_snapshot(
        &mut self,
        snapshot: WorkspaceSnapshot,
    ) -> Result<(), MetadataValidationError> {
        self.change(|candidate| candidate.update_snapshot_inner(snapshot))
    }
    pub fn select_workspace(
        &mut self,
        id: Option<WorkspaceId>,
    ) -> Result<(), MetadataValidationError> {
        self.change(|candidate| candidate.select_workspace_inner(id))
    }

    pub fn validate(&self) -> Result<(), MetadataValidationError> {
        if self.version != METADATA_VERSION {
            return Err(MetadataValidationError::UnsupportedVersion(self.version));
        }
        if self.projects.len() > MAX_PROJECTS || self.workspaces.len() > MAX_WORKSPACES {
            return Err(MetadataValidationError::TooManyWorkspaces);
        }
        if self.locale_override.as_ref().is_some_and(|locale| {
            locale.is_empty()
                || locale.len() > 64
                || locale.chars().any(|character| character.is_control())
        }) {
            return Err(MetadataValidationError::InvalidLocale);
        }
        validate_order(&self.project_order, self.projects.keys())?;
        validate_order(&self.workspace_order, self.workspaces.keys())?;
        if let Some(active) = &self.active_workspace
            && !self.workspaces.contains_key(active)
        {
            return Err(MetadataValidationError::MissingActiveWorkspace);
        }
        for (id, project) in &self.projects {
            if id != &project.id
                || !valid_text(&project.display_name, MAX_NAME_BYTES)
                || project.description.as_ref().is_some_and(|text| {
                    text.len() > MAX_DESCRIPTION_BYTES || text.chars().any(char::is_control)
                })
            {
                return Err(MetadataValidationError::InvalidProject);
            }
        }
        let mut owners = HashSet::new();
        let mut names = HashSet::new();
        for (workspace_id, definition) in &self.workspaces {
            if workspace_id != &definition.id
                || !self.projects.contains_key(&definition.project_id)
                || !valid_text(&definition.name, MAX_NAME_BYTES)
            {
                return Err(MetadataValidationError::InvalidWorkspace(
                    "invalid workspace definition".into(),
                ));
            }
            if !names.insert((
                definition.project_id.clone(),
                definition.name.to_lowercase(),
            )) {
                return Err(MetadataValidationError::DuplicateWorkspaceName);
            }
            if definition.session_ids.len() > MAX_SESSIONS_PER_WORKSPACE {
                return Err(MetadataValidationError::TooManySessions);
            }
            if definition
                .session_ids
                .iter()
                .any(|session| !valid_session(session))
            {
                return Err(MetadataValidationError::InvalidSessionId);
            }
            if definition
                .session_ids
                .iter()
                .any(|session| !owners.insert(session.clone()))
            {
                return Err(MetadataValidationError::DuplicateSessionOwner);
            }
        }
        if self.snapshots.len() != self.workspaces.len() {
            return Err(MetadataValidationError::SnapshotMismatch);
        }
        for (workspace_id, snapshot) in &self.snapshots {
            let Some(definition) = self.workspaces.get(workspace_id) else {
                return Err(MetadataValidationError::SnapshotMismatch);
            };
            if workspace_id != &snapshot.workspace_id
                || snapshot.workspace_root != definition.root()
            {
                return Err(MetadataValidationError::WorkspaceKeyMismatch);
            }
            let tabs = WorkspaceSnapshotAdapter::validate_structure(snapshot)
                .map_err(|error| MetadataValidationError::InvalidWorkspace(error.to_string()))?;
            for tab in tabs {
                if let RestoredTabDescriptor::Available(WorkspaceTabKey::Session { session_id }) =
                    tab
                    && !definition.session_ids.contains(&session_id)
                {
                    return Err(MetadataValidationError::ForeignSessionTab);
                }
            }
        }
        Ok(())
    }

    fn register_project_inner(
        &mut self,
        mut project: ProjectMetadata,
    ) -> Result<(), MetadataValidationError> {
        if self.projects.contains_key(&project.id) {
            return Ok(());
        }
        project.display_name = normalized_name(project.display_name)?;
        if self.projects.len() >= MAX_PROJECTS {
            return Err(MetadataValidationError::TooManyWorkspaces);
        }
        if project.description.as_ref().is_some_and(|text| {
            text.len() > MAX_DESCRIPTION_BYTES || text.chars().any(char::is_control)
        }) {
            return Err(MetadataValidationError::InvalidProject);
        }
        self.projects.insert(project.id.clone(), project.clone());
        self.project_order.push(project.id);
        Ok(())
    }

    fn update_project_inner(
        &mut self,
        id: &ProjectId,
        display_name: String,
        description: Option<String>,
    ) -> Result<(), MetadataValidationError> {
        let display_name = normalized_name(display_name)?;
        if description.as_ref().is_some_and(|value| {
            value.len() > MAX_DESCRIPTION_BYTES || value.chars().any(char::is_control)
        }) {
            return Err(MetadataValidationError::InvalidProject);
        }
        let project = self
            .projects
            .get_mut(id)
            .ok_or(MetadataValidationError::InvalidProject)?;
        project.display_name = display_name;
        project.description = description;
        Ok(())
    }

    fn create_workspace_inner(
        &mut self,
        project_id: &ProjectId,
        name: String,
    ) -> Result<WorkspaceId, MetadataValidationError> {
        let name = normalized_name(name)?;
        if !self.projects.contains_key(project_id) {
            return Err(MetadataValidationError::InvalidProject);
        }
        if self
            .workspaces
            .values()
            .any(|w| &w.project_id == project_id && w.name.to_lowercase() == name.to_lowercase())
        {
            return Err(MetadataValidationError::DuplicateWorkspaceName);
        }
        if self.workspaces.len() >= MAX_WORKSPACES {
            return Err(MetadataValidationError::TooManyWorkspaces);
        }
        let id = self.next_workspace_id();
        let project = self.projects.get(project_id).unwrap();
        let snapshot = WorkspaceSnapshot::for_workspace(id.clone(), project.id.as_path());
        self.workspaces.insert(
            id.clone(),
            WorkspaceDefinition {
                id: id.clone(),
                project_id: project_id.clone(),
                checkout: None,
                name,
                session_ids: vec![],
            },
        );
        self.workspace_order.push(id.clone());
        self.snapshots.insert(id.clone(), snapshot);
        Ok(id)
    }

    fn rename_workspace_inner(
        &mut self,
        id: &WorkspaceId,
        name: String,
    ) -> Result<(), MetadataValidationError> {
        let name = normalized_name(name)?;
        let workset = self
            .workspaces
            .get(id)
            .ok_or(MetadataValidationError::MissingWorkspace)?;
        if self.workspaces.values().any(|w| {
            w.id != *id
                && w.project_id == workset.project_id
                && w.name.to_lowercase() == name.to_lowercase()
        }) {
            return Err(MetadataValidationError::DuplicateWorkspaceName);
        }
        self.workspaces.get_mut(id).unwrap().name = name;
        Ok(())
    }

    fn remove_workspace_inner(&mut self, id: &WorkspaceId) -> Result<(), MetadataValidationError> {
        if !self.workspaces.contains_key(id) {
            return Err(MetadataValidationError::MissingWorkspace);
        }
        if self.active_workspace.as_ref() == Some(id) {
            self.active_workspace = None;
        }
        self.workspaces.remove(id);
        self.snapshots.remove(id);
        self.workspace_order.retain(|item| item != id);
        Ok(())
    }

    fn remove_project_inner(&mut self, id: &ProjectId) -> Result<(), MetadataValidationError> {
        if self.workspaces.values().any(|w| &w.project_id == id) {
            return Err(MetadataValidationError::ProjectHasWorkspaces);
        }
        if self.projects.remove(id).is_none() {
            return Err(MetadataValidationError::InvalidProject);
        }
        self.project_order.retain(|item| item != id);
        Ok(())
    }

    fn assign_session_inner(
        &mut self,
        id: &WorkspaceId,
        session_id: SessionId,
    ) -> Result<(), MetadataValidationError> {
        if !valid_session(&session_id) {
            return Err(MetadataValidationError::InvalidSessionId);
        }
        if self.session_owner(&session_id).is_some() {
            return Err(MetadataValidationError::DuplicateSessionOwner);
        }
        let workspace = self
            .workspaces
            .get_mut(id)
            .ok_or(MetadataValidationError::MissingWorkspace)?;
        if workspace.session_ids.len() >= MAX_SESSIONS_PER_WORKSPACE {
            return Err(MetadataValidationError::TooManySessions);
        }
        workspace.session_ids.push(session_id);
        Ok(())
    }
    pub fn session_owner(&self, id: &SessionId) -> Option<&WorkspaceId> {
        self.workspaces
            .iter()
            .find_map(|(key, w)| w.session_ids.contains(id).then_some(key))
    }
    fn update_snapshot_inner(
        &mut self,
        snapshot: WorkspaceSnapshot,
    ) -> Result<(), MetadataValidationError> {
        let Some(definition) = self.workspaces.get(&snapshot.workspace_id) else {
            return Err(MetadataValidationError::MissingWorkspace);
        };
        if self
            .projects
            .get(&definition.project_id)
            .is_none_or(|_| snapshot.workspace_root != definition.root())
        {
            return Err(MetadataValidationError::WorkspaceKeyMismatch);
        }
        let tabs = WorkspaceSnapshotAdapter::validate_structure(&snapshot)
            .map_err(|err| MetadataValidationError::InvalidWorkspace(err.to_string()))?;
        if tabs.iter().any(|tab| matches!(tab, RestoredTabDescriptor::Available(WorkspaceTabKey::Session { session_id }) if !definition.session_ids.contains(session_id))) { return Err(MetadataValidationError::ForeignSessionTab); }
        self.snapshots
            .insert(snapshot.workspace_id.clone(), snapshot);
        Ok(())
    }
    fn select_workspace_inner(
        &mut self,
        id: Option<WorkspaceId>,
    ) -> Result<(), MetadataValidationError> {
        if id
            .as_ref()
            .is_some_and(|id| !self.workspaces.contains_key(id))
        {
            return Err(MetadataValidationError::MissingActiveWorkspace);
        }
        self.active_workspace = id;
        Ok(())
    }

    fn next_workspace_id(&self) -> WorkspaceId {
        loop {
            let id = WorkspaceId::new();
            if !self.workspaces.contains_key(&id) {
                return id;
            }
        }
    }
}

pub(in crate::persistence) fn valid_text(value: &str, max: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= max
        && !value.chars().any(char::is_control)
}

/// Registry roots are persisted project identities: absolute and normalized.
pub(in crate::persistence) fn valid_project_root(path: &std::path::Path) -> bool {
    ProjectId::from_persisted_path(path).is_ok()
}

/// A session identity that may be registered but not necessarily opened.
pub(in crate::persistence) fn valid_session_identity(id: &SessionId) -> bool {
    valid_session(id)
}

pub(in crate::persistence) fn normalized_name(
    value: String,
) -> Result<String, MetadataValidationError> {
    let value = value.trim().to_owned();
    if valid_text(&value, MAX_NAME_BYTES) {
        Ok(value)
    } else {
        Err(MetadataValidationError::InvalidProject)
    }
}
fn valid_session(id: &SessionId) -> bool {
    !id.0.is_empty() && id.0.len() <= 512 && !id.0.chars().any(char::is_control)
}
fn validate_order<'a, T: Eq + std::hash::Hash + Clone + 'a>(
    order: &[T],
    keys: impl Iterator<Item = &'a T>,
) -> Result<(), MetadataValidationError> {
    let expected: HashSet<_> = keys.cloned().collect();
    let actual: HashSet<_> = order.iter().cloned().collect();
    if actual != expected || actual.len() != order.len() {
        Err(MetadataValidationError::InvalidOrder)
    } else {
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MetadataValidationError {
    UnsupportedVersion(u32),
    TooManyWorkspaces,
    InvalidLocale,
    MissingActiveWorkspace,
    WorkspaceKeyMismatch,
    InvalidWorkspace(String),
    InvalidProject,
    InvalidOrder,
    SnapshotMismatch,
    DuplicateSessionOwner,
    ForeignSessionTab,
    DuplicateWorkspaceName,
    ProjectHasWorkspaces,
    MissingWorkspace,
    InvalidSessionId,
    TooManySessions,
}

impl fmt::Display for MetadataValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for MetadataValidationError {}

#[derive(Debug)]
pub enum MetadataLoadError {
    Io(std::io::Error),
    LegacyVersion,
    UnsupportedVersion(u32),
    Corrupt(String),
}

impl fmt::Display for MetadataLoadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "failed to read GUI metadata: {error}"),
            Self::LegacyVersion => formatter.write_str("GUI metadata version 1 or 2 is retired"),
            Self::UnsupportedVersion(version) => {
                write!(formatter, "unsupported GUI metadata version {version}")
            }
            Self::Corrupt(error) => write!(formatter, "invalid GUI metadata: {error}"),
        }
    }
}

impl std::error::Error for MetadataLoadError {}

pub(super) fn decode_metadata(bytes: &[u8]) -> Result<UiStateV3, MetadataLoadError> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| MetadataLoadError::Corrupt(error.to_string()))?;
    let version = value
        .get("version")
        .and_then(Value::as_u64)
        .ok_or_else(|| MetadataLoadError::Corrupt("missing numeric version".into()))?;
    if version == 1 || version == 2 {
        return Err(MetadataLoadError::LegacyVersion);
    }
    if version != u64::from(METADATA_VERSION) {
        return Err(MetadataLoadError::UnsupportedVersion(
            u32::try_from(version).unwrap_or(u32::MAX),
        ));
    }
    let metadata: UiStateV3 = serde_json::from_value(value)
        .map_err(|error| MetadataLoadError::Corrupt(error.to_string()))?;
    metadata
        .validate()
        .map_err(|error| MetadataLoadError::Corrupt(error.to_string()))?;
    Ok(metadata)
}
