//! Versioned client document: desktop preferences plus backend-scoped
//! navigation and dock snapshots.
//!
//! Appearance, theme, locale, active selection, ordering and the neutral dock
//! snapshots are client-owned. Workspace definitions and contained roots are
//! backend-owned, and unsubmitted drafts live in their own client namespace.
//! A client entry therefore only *references* backend identities by scope.

use std::{
    collections::{HashMap, HashSet},
    fmt::{Display, Formatter},
    hash::Hash,
};

use morino_api::{BackendId, WorkspaceKey};
use morino_domain::{
    SessionId,
    settings::{
        appearance::{AppearancePreference, ThemeIntensity, ThemePreset},
        file_tree::FileTreePreferences,
        fonts::FontPreferences,
        material::MaterialPreferences,
        notifications::NotificationPreferences,
        shortcuts::{Platform, ShortcutPreferences},
        syntax::{FileLanguageOverrides, SyntaxThemePreferences},
    },
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId, WorkspaceTabKey},
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::{
    dock::{RestoredTabDescriptor, WorkspaceSnapshot, WorkspaceSnapshotAdapter},
    paths::{MAX_WORKSPACES, valid_generation_name, valid_text},
};

/// Minimal read-only registry projection required to validate client-owned references.
pub trait RegistryView {
    fn backend_id(&self) -> &BackendId;
    fn projects(&self) -> &HashMap<ProjectId, ProjectMetadata>;
    fn workspaces(&self) -> &HashMap<WorkspaceId, WorkspaceDefinition>;
}

/// Detached registry projection constructed from daemon readback or local store loading.
#[derive(Clone, Debug, PartialEq)]
pub struct RegistryProjection {
    pub generation: String,
    pub backend_id: BackendId,
    pub revision: u64,
    pub projects: HashMap<ProjectId, ProjectMetadata>,
    pub workspaces: HashMap<WorkspaceId, WorkspaceDefinition>,
    pub session_epochs: HashMap<SessionId, u64>,
}

impl RegistryProjection {
    pub fn new(generation: String, backend_id: BackendId) -> Self {
        Self {
            generation,
            backend_id,
            revision: 0,
            projects: HashMap::new(),
            workspaces: HashMap::new(),
            session_epochs: HashMap::new(),
        }
    }

    pub fn session_owner(&self, session: &SessionId) -> Option<&WorkspaceId> {
        self.workspaces
            .iter()
            .find(|(_, row)| row.session_ids.contains(session))
            .map(|(id, _)| id)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !valid_generation_name(&self.generation) {
            return Err("InvalidGeneration".into());
        }
        if self.projects.len() > MAX_WORKSPACES || self.workspaces.len() > MAX_WORKSPACES {
            return Err("TooManyWorkspaces".into());
        }
        for (id, project) in &self.projects {
            if id != &project.id
                || !valid_text(&project.display_name, 256)
                || project
                    .description
                    .as_ref()
                    .is_some_and(|text| text.len() > 4096 || text.chars().any(char::is_control))
                || ProjectId::from_persisted_path(project.id.as_path()).is_err()
            {
                return Err("InvalidProject".into());
            }
        }
        let mut owners = HashSet::new();
        let mut checkouts = HashSet::new();
        for (workspace_id, definition) in &self.workspaces {
            if workspace_id != &definition.id
                || !self.projects.contains_key(&definition.project_id)
                || !valid_text(&definition.name, 256)
                || definition.checkout.as_ref().is_some_and(|root| {
                    ProjectId::from_persisted_path(root).is_err()
                        || root == definition.project_id.as_path()
                        || !checkouts.insert(root)
                })
            {
                return Err("InvalidWorkspace".into());
            }
            if definition.session_ids.len() > 512
                || definition.session_ids.iter().any(|session| {
                    session.0.is_empty()
                        || session.0.len() > 512
                        || session.0.chars().any(char::is_control)
                })
            {
                return Err("InvalidSessionId".into());
            }
            if definition
                .session_ids
                .iter()
                .any(|session| !owners.insert(session.clone()))
            {
                return Err("DuplicateSessionOwnership".into());
            }
        }
        Ok(())
    }
}

impl RegistryView for RegistryProjection {
    fn backend_id(&self) -> &BackendId {
        &self.backend_id
    }

    fn projects(&self) -> &HashMap<ProjectId, ProjectMetadata> {
        &self.projects
    }

    fn workspaces(&self) -> &HashMap<WorkspaceId, WorkspaceDefinition> {
        &self.workspaces
    }
}

pub const CLIENT_STATE_VERSION: u32 = 4;
const MAX_CLIENT_BACKENDS: usize = 16;
const MAX_LOCALE_BYTES: usize = 64;

/// Client preferences and navigation for one backend namespace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientBackendState {
    pub backend_id: BackendId,
    /// Project ordering scoped to this backend. Not a definition owner.
    pub project_order: Vec<ProjectId>,
    /// Workspace ordering scoped to this backend. Not a definition owner.
    pub workspace_order: Vec<WorkspaceId>,
    /// Neutral dock/navigator snapshots keyed by workspace identity.
    pub snapshots: HashMap<WorkspaceId, WorkspaceSnapshot>,
    /// File view preferences; no file content or backend definitions.
    #[serde(default, deserialize_with = "deserialize_file_languages")]
    pub file_languages: HashMap<WorkspaceId, FileLanguageOverrides>,
}

fn deserialize_file_languages<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<WorkspaceId, FileLanguageOverrides>, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = HashMap<WorkspaceId, FileLanguageOverrides>;
        fn expecting(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("unique workspace file-language preferences")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut result = HashMap::new();
            while let Some((id, overrides)) =
                map.next_entry::<WorkspaceId, FileLanguageOverrides>()?
            {
                if result.insert(id, overrides).is_some() {
                    return Err(serde::de::Error::custom(
                        "duplicate file-language workspace",
                    ));
                }
            }
            Ok(result)
        }
    }
    deserializer.deserialize_map(Visitor)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientStateV4 {
    pub version: u32,
    pub generation: String,
    pub appearance: AppearancePreference,
    pub theme_preset: ThemePreset,
    #[serde(default)]
    pub theme_intensity: ThemeIntensity,
    pub locale_override: Option<String>,
    pub syntax_themes: SyntaxThemePreferences,
    pub fonts: FontPreferences,
    pub shortcuts: ShortcutPreferences,
    pub materials: MaterialPreferences,
    #[serde(default)]
    pub notifications: NotificationPreferences,
    pub file_tree: FileTreePreferences,
    /// `None` remains unselected; it is never derived from the process dir.
    pub active_workspace: Option<WorkspaceKey>,
    pub backends: Vec<ClientBackendState>,
}

impl ClientStateV4 {
    /// Defaults for a backend namespace with no client entry yet.
    pub fn new(generation: String, backend_id: BackendId) -> Self {
        Self {
            version: CLIENT_STATE_VERSION,
            generation,
            appearance: AppearancePreference::System,
            theme_preset: ThemePreset::default(),
            theme_intensity: ThemeIntensity::default(),
            locale_override: None,
            syntax_themes: SyntaxThemePreferences::default(),
            fonts: Default::default(),
            shortcuts: Default::default(),
            materials: Default::default(),
            notifications: Default::default(),
            file_tree: Default::default(),
            active_workspace: None,
            backends: vec![ClientBackendState {
                backend_id,
                project_order: Vec::new(),
                workspace_order: Vec::new(),
                snapshots: HashMap::new(),
                file_languages: HashMap::new(),
            }],
        }
    }

    /// Validate the local document envelope and client-global preferences.
    /// Does not admit workspace, ordering, file or snapshot references: those
    /// require `validate_against_registry` after connecting to their backend.
    pub fn validate_local(&self) -> Result<(), ClientStateError> {
        if self.version != CLIENT_STATE_VERSION {
            return Err(ClientStateError::UnsupportedVersion(self.version));
        }
        if !valid_generation_name(&self.generation) {
            return Err(ClientStateError::InvalidGeneration);
        }
        if self.locale_override.as_ref().is_some_and(|locale| {
            locale.is_empty()
                || locale.len() > MAX_LOCALE_BYTES
                || locale.chars().any(char::is_control)
        }) {
            return Err(ClientStateError::InvalidLocale);
        }
        if self.backends.len() > MAX_CLIENT_BACKENDS {
            return Err(ClientStateError::TooManyBackends);
        }
        if !self.syntax_themes.is_valid() {
            return Err(ClientStateError::InvalidSyntaxTheme);
        }
        if !self.fonts.is_valid() {
            return Err(ClientStateError::InvalidFont);
        }
        self.shortcuts
            .validate(Platform::current())
            .map_err(|_| ClientStateError::InvalidShortcuts)?;
        let mut seen = HashSet::new();
        for entry in &self.backends {
            if !seen.insert(entry.backend_id.clone()) {
                return Err(ClientStateError::DuplicateBackend);
            }
        }
        let Some(active) = &self.active_workspace else {
            return Ok(());
        };
        let entry = self
            .backends
            .iter()
            .find(|entry| entry.backend_id == active.backend)
            .ok_or(ClientStateError::UnknownActiveBackend)?;
        let _ = entry;
        Ok(())
    }

    /// Validate the envelope and active workspace against the backend registry.
    pub fn validate(&self, backend: &impl RegistryView) -> Result<(), ClientStateError> {
        self.validate_local()?;
        if let Some(active) = &self.active_workspace
            && &active.backend == backend.backend_id()
            && !backend.workspaces().contains_key(&active.workspace)
        {
            return Err(ClientStateError::UnknownActiveWorkspace);
        }
        Ok(())
    }

    /// Discard references only in the namespace covered by a full registry.
    /// Callers must still validate the result before using or writing it.
    pub fn prune_missing_registry_references(
        &mut self,
        backend: &impl RegistryView,
    ) -> Result<bool, ClientStateError> {
        self.validate_local()?;
        let mut changed = false;
        if self.active_workspace.as_ref().is_some_and(|key| {
            &key.backend == backend.backend_id()
                && !backend.workspaces().contains_key(&key.workspace)
        }) {
            self.active_workspace = None;
            changed = true;
        }
        if let Some(entry) = self
            .backends
            .iter_mut()
            .find(|entry| &entry.backend_id == backend.backend_id())
        {
            let before = (
                entry.project_order.len(),
                entry.workspace_order.len(),
                entry.snapshots.len(),
                entry.file_languages.len(),
            );
            entry
                .project_order
                .retain(|id| backend.projects().contains_key(id));
            entry
                .workspace_order
                .retain(|id| backend.workspaces().contains_key(id));
            entry
                .snapshots
                .retain(|id, _| backend.workspaces().contains_key(id));
            entry
                .file_languages
                .retain(|id, _| backend.workspaces().contains_key(id));
            changed |= before
                != (
                    entry.project_order.len(),
                    entry.workspace_order.len(),
                    entry.snapshots.len(),
                    entry.file_languages.len(),
                );
        }
        Ok(changed)
    }

    /// Cross-validate the client entry for the active backend against the
    /// backend registry: ordering references must be registered and neutral
    /// snapshots must match a registered workspace root.
    pub fn validate_against_registry(
        &self,
        backend: &impl RegistryView,
    ) -> Result<(), ClientStateError> {
        self.validate(backend)?;
        let Some(entry) = self
            .backends
            .iter()
            .find(|e| &e.backend_id == backend.backend_id())
        else {
            return Ok(());
        };
        validate_order_references(&entry.project_order, backend.projects().keys().cloned())
            .map_err(|_| ClientStateError::InvalidOrder)?;
        validate_order_references(&entry.workspace_order, backend.workspaces().keys().cloned())
            .map_err(|_| ClientStateError::InvalidOrder)?;
        if entry.file_languages.len() > MAX_WORKSPACES
            || entry
                .file_languages
                .keys()
                .any(|id| !backend.workspaces().contains_key(id))
        {
            return Err(ClientStateError::FileLanguageWithoutWorkspace);
        }
        for (workspace_id, snapshot) in &entry.snapshots {
            let Some(definition) = backend.workspaces().get(workspace_id) else {
                return Err(ClientStateError::SnapshotWithoutWorkspace);
            };
            let Some(_) = backend.projects().get(&definition.project_id) else {
                return Err(ClientStateError::SnapshotWithoutWorkspace);
            };
            if workspace_id != &snapshot.workspace_id
                || snapshot.workspace_root != definition.root()
            {
                return Err(ClientStateError::WorkspaceKeyMismatch);
            }
            let tabs = WorkspaceSnapshotAdapter::validate_structure(snapshot)
                .map_err(|error| ClientStateError::InvalidSnapshot(error.to_string()))?;
            for tab in tabs {
                if let RestoredTabDescriptor::Available(WorkspaceTabKey::Session { session_id }) =
                    tab
                    && !definition.session_ids.contains(&session_id)
                {
                    return Err(ClientStateError::ForeignSessionTab);
                }
            }
        }
        if entry.project_order.len() > MAX_WORKSPACES
            || entry.workspace_order.len() > MAX_WORKSPACES
        {
            return Err(ClientStateError::InvalidOrder);
        }
        Ok(())
    }
}

fn validate_order_references<T: Eq + Hash + Clone>(
    order: &[T],
    keys: impl Iterator<Item = T>,
) -> Result<(), ()> {
    let expected: HashSet<_> = keys.collect();
    let actual: HashSet<_> = order.iter().cloned().collect();
    // Registry additions are durable before clients learn their identities.
    // Existing client order remains valid during that interval; it may only
    // reference registered identities and must still reject duplicates.
    if !actual.is_subset(&expected) || actual.len() != order.len() {
        Err(())
    } else {
        Ok(())
    }
}

/// Human-readable workspace reference validation for client ordering entries.
pub fn valid_workspace_reference(value: &str) -> bool {
    valid_text(value, 128)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientStateError {
    UnsupportedVersion(u32),
    InvalidGeneration,
    InvalidLocale,
    InvalidSyntaxTheme,
    InvalidFont,
    InvalidShortcuts,
    FileLanguageWithoutWorkspace,
    TooManyBackends,
    DuplicateBackend,
    UnknownActiveBackend,
    UnknownActiveWorkspace,
    InvalidOrder,
    SnapshotWithoutWorkspace,
    WorkspaceKeyMismatch,
    InvalidSnapshot(String),
    ForeignSessionTab,
}

impl Display for ClientStateError {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for ClientStateError {}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn registry_projection_allows_duplicate_workspace_names_with_distinct_ids() {
        let backend_id = BackendId::parse("local").unwrap();
        let project_id = ProjectId::from_persisted_path(Path::new("/tmp/project")).unwrap();
        let mut projection = RegistryProjection::new("gen-1".into(), backend_id);
        projection.projects.insert(
            project_id.clone(),
            ProjectMetadata {
                id: project_id.clone(),
                display_name: "project".into(),
                description: None,
            },
        );
        for _ in 0..2 {
            let id = WorkspaceId::new();
            projection.workspaces.insert(
                id.clone(),
                WorkspaceDefinition {
                    id,
                    project_id: project_id.clone(),
                    checkout: None,
                    name: "New workspace".into(),
                    session_ids: Vec::new(),
                },
            );
        }
        assert_eq!(projection.validate(), Ok(()));
    }

    #[test]
    fn client_state_defaults_missing_theme_intensity_and_roundtrips() {
        let backend_id = BackendId::parse("local").unwrap();
        let state = ClientStateV4::new("gen-1".into(), backend_id);
        assert_eq!(state.theme_intensity.level(), 5);
        let mut legacy = serde_json::to_value(&state).unwrap();
        legacy.as_object_mut().unwrap().remove("themeIntensity");
        let decoded: ClientStateV4 = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded.theme_intensity.level(), 5);

        let mut updated = state;
        updated.theme_intensity = ThemeIntensity::new(8).unwrap();
        let roundtrip: ClientStateV4 =
            serde_json::from_value(serde_json::to_value(&updated).unwrap()).unwrap();
        assert_eq!(roundtrip.theme_intensity.level(), 8);
    }

    #[test]
    fn client_state_defaults_missing_notifications_and_roundtrips() {
        let backend_id = BackendId::parse("local").unwrap();
        let state = ClientStateV4::new("gen-1".into(), backend_id);
        assert_eq!(state.notifications, NotificationPreferences::default());
        let mut legacy = serde_json::to_value(&state).unwrap();
        legacy.as_object_mut().unwrap().remove("notifications");
        let decoded: ClientStateV4 = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded.notifications, NotificationPreferences::default());

        let mut updated = state;
        updated.notifications.sound_enabled = false;
        updated.notifications.badge_enabled = false;
        updated.notifications.notify_on_completion = false;
        let roundtrip: ClientStateV4 =
            serde_json::from_value(serde_json::to_value(&updated).unwrap()).unwrap();
        assert_eq!(roundtrip.notifications, updated.notifications);
    }
}
