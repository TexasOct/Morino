use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU64,
};

use octarium_api::{BackendError, BackendId, ErrorCode, WorkspaceKey};
use octarium_domain::{
    settings::{
        appearance::{AppearancePreference, ThemePreset},
        file_tree::{FileTreePreferenceChange, FileTreePreferences},
        fonts::{FontPreferences, FontTarget},
        locale::LocalePreference,
        material::{MaterialIntensity, MaterialPreferences},
        syntax::{SyntaxThemePatch, SyntaxThemePreferences},
    },
    workspace::{ProjectId, WorkspaceFileId, WorkspaceId},
};
use serde::{Deserialize, Serialize};

use super::{FileViewState, FileViews, LayoutEpoch, LayoutRecord, MAX_FILE_VIEWS, WorkspaceLayout};

pub(super) const SCHEMA: u32 = 2;

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Revision(pub u64);

impl Revision {
    fn next(self) -> Result<Self, BackendError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or_else(|| invalid("presentation revision exhausted"))
    }
}

/// Identity of a logical window, assigned by the client (not a native window handle).
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WindowId(pub NonZeroU64);

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectKey {
    pub backend: BackendId,
    pub project: ProjectId,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Navigation {
    /// Preferred workspace for this window, not a claim that it is open or authorized.
    pub workspace: Option<WorkspaceKey>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectOrder {
    /// Workspace identities relative to the owning project and backend key.
    pub workspaces: Vec<WorkspaceId>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectListOrder {
    /// Project identities relative to the owning backend.
    pub projects: Vec<ProjectId>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Settings {
    pub appearance: AppearancePreference,
    pub theme_preset: ThemePreset,
    pub locale_override: Option<String>,
    pub fonts: FontPreferences,
    pub material: MaterialPreferences,
    pub syntax: SyntaxThemePreferences,
    pub file_tree: FileTreePreferences,
}

#[derive(Clone, Debug)]
pub enum SettingsPatch {
    Appearance(AppearancePreference),
    ThemePreset(ThemePreset),
    Locale(LocalePreference),
    Font {
        target: FontTarget,
        family: Option<String>,
    },
    MaterialEnabled(bool),
    MaterialIntensity(MaterialIntensity),
    Syntax(SyntaxThemePatch),
    FileTree(FileTreePreferenceChange),
}

#[derive(Clone, Debug)]
pub enum ProjectOrderIntent {
    /// Complete active ordering input from the controller, never a filtered or offline list.
    /// Surviving IDs keep their relative order; new IDs append in input order.
    Reconcile { members: Vec<WorkspaceKey> },
    /// The controller supplies the current visible members of this exact project in By Project
    /// mode. Store checks both anchors against that list and the expected saved order.
    Move {
        moved: WorkspaceKey,
        before: Option<WorkspaceKey>,
        visible: Vec<WorkspaceKey>,
    },
}

#[derive(Clone, Debug)]
pub enum ProjectListOrderIntent {
    /// Complete active ordering input from the controller, never a filtered or offline list.
    /// Surviving IDs keep their relative order; new IDs append in input order.
    Reconcile { members: Vec<ProjectKey> },
    /// The controller supplies the current visible projects of this exact backend in By Project
    /// mode. Store checks both anchors against that list and the expected saved order.
    Move {
        moved: ProjectKey,
        before: Option<ProjectKey>,
        visible: Vec<ProjectKey>,
    },
}

#[derive(Clone, Debug)]
pub enum Patch {
    Settings(SettingsPatch),
    Navigate {
        window: WindowId,
        expected: Revision,
        workspace: Option<WorkspaceKey>,
    },
    Order {
        project: ProjectKey,
        expected: Revision,
        intent: ProjectOrderIntent,
    },
    ProjectOrder {
        backend: BackendId,
        expected: Revision,
        intent: ProjectListOrderIntent,
    },
    /// All fields affected by one settled layout change. No drag preview or resource operation.
    Layout {
        workspace: WorkspaceKey,
        expected: Revision,
        epoch: LayoutEpoch,
        layout: WorkspaceLayout,
    },
    /// Only change the Inspector's user choice, never dock geometry or tree disclosure.
    Inspector {
        workspace: WorkspaceKey,
        epoch: LayoutEpoch,
        page: super::InspectorPage,
        visible: Option<bool>,
    },
    /// Relative directory changes, not an entire tree captured by a stale observer.
    Disclosure {
        workspace: WorkspaceKey,
        epoch: LayoutEpoch,
        opened: Vec<octarium_domain::workspace::WorkspaceFileId>,
        closed: Vec<octarium_domain::workspace::WorkspaceFileId>,
    },
    /// Clear persisted local references after the controller receives a valid lifecycle event.
    /// Checks epoch, not revision, so current geometry is kept even if another window edited it.
    ClearWorkspaceReferences {
        workspace: WorkspaceKey,
        epoch: LayoutEpoch,
    },
    /// Enable edits after controller reconciliation. Does not reopen anything.
    EnableWorkspaceLayout {
        workspace: WorkspaceKey,
        epoch: LayoutEpoch,
    },
    /// Replace one file's viewer mode and scroll offsets without touching Dock geometry.
    FileView {
        workspace: WorkspaceKey,
        file: WorkspaceFileId,
        state: FileViewState,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Versioned<T> {
    pub revision: Revision,
    pub value: T,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum Key {
    Settings,
    Layout(WorkspaceKey),
    FileViews(WorkspaceKey),
    Order(ProjectKey),
    ProjectOrder(BackendId),
    Navigation(WindowId),
}

/// A typed, exact-key read and watch target. Missing keys read as revision zero + default value.
#[derive(Clone)]
pub struct Selector<T> {
    pub(super) key: Key,
    pub(super) read: fn(&Document, &Key) -> Versioned<T>,
}

impl Selector<Settings> {
    pub fn settings() -> Self {
        Self {
            key: Key::Settings,
            read: |doc, _| doc.settings.clone(),
        }
    }
}

macro_rules! selector {
    ($value:ty, $name:ident, $key_type:ty, $key:ident, $field:ident) => {
        impl Selector<$value> {
            pub fn $name(key: $key_type) -> Self {
                Self {
                    key: Key::$key(key),
                    read: |doc, key| {
                        let Key::$key(key) = key else {
                            unreachable!("selector key type")
                        };
                        doc.$field.get(key).cloned().unwrap_or_default()
                    },
                }
            }
        }
    };
}

selector!(LayoutRecord, layout, WorkspaceKey, Layout, layout);
selector!(FileViews, file_views, WorkspaceKey, FileViews, file_views);
selector!(ProjectOrder, order, ProjectKey, Order, workspace_order);
selector!(
    ProjectListOrder,
    project_order,
    BackendId,
    ProjectOrder,
    project_order
);
selector!(Navigation, navigation, WindowId, Navigation, navigation);

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Document {
    pub(super) schema: u32,
    pub(super) revision: Revision,
    settings: Versioned<Settings>,
    #[serde(with = "entries")]
    layout: HashMap<WorkspaceKey, Versioned<LayoutRecord>>,
    #[serde(default, with = "entries")]
    file_views: HashMap<WorkspaceKey, Versioned<FileViews>>,
    #[serde(with = "entries")]
    navigation: HashMap<WindowId, Versioned<Navigation>>,
    #[serde(with = "entries")]
    workspace_order: HashMap<ProjectKey, Versioned<ProjectOrder>>,
    #[serde(default, with = "entries")]
    project_order: HashMap<BackendId, Versioned<ProjectListOrder>>,
}

impl Default for Document {
    fn default() -> Self {
        Self {
            schema: SCHEMA,
            revision: Revision::default(),
            settings: Versioned::default(),
            layout: HashMap::new(),
            file_views: HashMap::new(),
            navigation: HashMap::new(),
            workspace_order: HashMap::new(),
            project_order: HashMap::new(),
        }
    }
}

impl Document {
    pub(super) fn validate(&self) -> Result<(), BackendError> {
        if self.schema != SCHEMA {
            return Err(BackendError::new(
                ErrorCode::Unsupported,
                "unsupported presentation schema",
            ));
        }
        validate_settings(&self.settings.value)?;
        if self.settings.revision > self.revision
            || self
                .settings
                .value
                .locale_override
                .as_deref()
                .is_some_and(|tag| {
                    LocalePreference::from_persisted(Some(tag)).persisted_override() != Some(tag)
                })
        {
            return Err(invalid("invalid persisted settings"));
        }
        let valid_revision = |rev| rev > Revision::default() && rev <= self.revision;
        for row in self.layout.values() {
            if !valid_revision(row.revision) || row.value.epoch.0 > row.revision.0 {
                return Err(invalid("invalid persisted layout revision"));
            }
            row.value.validate()?;
        }
        for row in self.file_views.values() {
            if !valid_revision(row.revision) {
                return Err(invalid("invalid persisted file views revision"));
            }
            row.value.validate()?;
        }
        for row in self.workspace_order.values() {
            let unique = row.value.workspaces.iter().collect::<HashSet<_>>();
            if !valid_revision(row.revision) || unique.len() != row.value.workspaces.len() {
                return Err(invalid("invalid persisted project order"));
            }
        }
        for row in self.project_order.values() {
            let unique = row.value.projects.iter().collect::<HashSet<_>>();
            if !valid_revision(row.revision) || unique.len() != row.value.projects.len() {
                return Err(invalid("invalid persisted project list order"));
            }
        }
        for row in self.navigation.values() {
            if !valid_revision(row.revision)
                || row
                    .value
                    .workspace
                    .as_ref()
                    .is_some_and(|key| self.cleared(key))
            {
                return Err(invalid("invalid persisted window navigation"));
            }
        }
        Ok(())
    }

    /// Normalize untouched (`revision == 0`) settings back to current defaults
    /// so changes to historical defaults (e.g. `ThemePreset::Teal` -> `Blue`)
    /// never invalidate an existing presentation document.
    pub(super) fn normalize_untouched_defaults(&mut self) {
        if self.settings.revision == Revision::default() {
            self.settings.value = Settings::default();
        }
    }

    fn cleared(&self, workspace: &WorkspaceKey) -> bool {
        self.layout
            .get(workspace)
            .is_some_and(|row| row.value.cleared)
    }

    /// Pure reduction: on an error nothing has changed; no debouncing, IO or effect execution.
    pub(super) fn reduce(&mut self, patch: Patch) -> Result<Vec<Key>, BackendError> {
        let revision = self.revision.next()?;
        let versioned_layout = |value| Versioned { revision, value };
        let keys = match patch {
            Patch::Settings(patch) => {
                let mut value = self.settings.value.clone();
                match patch {
                    SettingsPatch::Appearance(choice) => value.appearance = choice,
                    SettingsPatch::ThemePreset(choice) => value.theme_preset = choice,
                    SettingsPatch::Locale(choice) => {
                        value.locale_override = choice.persisted_override().map(str::to_owned)
                    }
                    SettingsPatch::Font { target, family } => value.fonts.set(target, family),
                    SettingsPatch::MaterialEnabled(choice) => value.material.enabled = choice,
                    SettingsPatch::MaterialIntensity(choice) => value.material.intensity = choice,
                    SettingsPatch::Syntax(choice) => choice.apply_to(&mut value.syntax),
                    SettingsPatch::FileTree(choice) => choice.apply(&mut value.file_tree),
                }
                validate_settings(&value)?;
                if self.settings.value == value {
                    return Ok(Vec::new());
                }
                self.settings = Versioned { revision, value };
                vec![Key::Settings]
            }
            Patch::Navigate {
                window,
                expected,
                workspace,
            } => {
                check_rev(self.navigation.get(&window), expected)?;
                if workspace.as_ref().is_some_and(|key| self.cleared(key)) {
                    return Err(stale_epoch());
                }
                // Even choosing the same workspace starts a new window navigation generation.
                self.navigation.insert(
                    window,
                    Versioned {
                        revision,
                        value: Navigation { workspace },
                    },
                );
                vec![Key::Navigation(window)]
            }
            Patch::Order {
                project,
                expected,
                intent,
            } => {
                let old = self.workspace_order.get(&project);
                check_rev(old, expected)?;
                let mut value = old.map(|row| row.value.clone()).unwrap_or_default();
                let original = value.clone();
                match intent {
                    ProjectOrderIntent::Reconcile { members } => {
                        let allowed = self.order_members(&project, &members)?;
                        value.workspaces.retain(|id| allowed.contains(id));
                        let present: HashSet<_> = value.workspaces.iter().cloned().collect();
                        value.workspaces.extend(
                            members
                                .into_iter()
                                .map(|key| key.workspace)
                                .filter(|id| !present.contains(id)),
                        );
                    }
                    ProjectOrderIntent::Move {
                        moved,
                        before,
                        visible,
                    } => {
                        let allowed = self.order_members(&project, &visible)?;
                        // Active new members have no saved slot yet. Validate/reorder in one CAS;
                        // never drop persisted invisible (including archived) siblings.
                        if self.workspace_order.iter().any(|(other, order)| {
                            other.backend == project.backend
                                && other != &project
                                && order.value.workspaces.iter().any(|id| allowed.contains(id))
                        }) {
                            return Err(invalid("foreign project member"));
                        }
                        let present: HashSet<_> = value.workspaces.iter().cloned().collect();
                        value.workspaces.extend(
                            visible
                                .iter()
                                .map(|k| k.workspace.clone())
                                .filter(|id| !present.contains(id)),
                        );
                        let locate = |key: &WorkspaceKey, list: &[WorkspaceId]| {
                            if key.backend != project.backend || !allowed.contains(&key.workspace) {
                                return Err(invalid(
                                    "move target is not a visible member of this project",
                                ));
                            }
                            list.iter()
                                .position(|id| id == &key.workspace)
                                .ok_or_else(|| {
                                    BackendError::new(
                                        ErrorCode::Conflict,
                                        "move target is absent from saved project order",
                                    )
                                })
                        };
                        let index = locate(&moved, &value.workspaces)?;
                        if before.as_ref() == Some(&moved) {
                            return Ok(Vec::new());
                        }
                        value.workspaces.remove(index);
                        let destination = match before {
                            Some(ref key) => locate(key, &value.workspaces)?,
                            None => value.workspaces.len(),
                        };
                        value.workspaces.insert(destination, moved.workspace);
                    }
                }
                if original == value {
                    return Ok(Vec::new());
                }
                self.workspace_order
                    .insert(project.clone(), Versioned { revision, value });
                vec![Key::Order(project)]
            }
            Patch::ProjectOrder {
                backend,
                expected,
                intent,
            } => {
                let old = self.project_order.get(&backend);
                check_rev(old, expected)?;
                let mut value = old.map(|row| row.value.clone()).unwrap_or_default();
                let original = value.clone();
                match intent {
                    ProjectListOrderIntent::Reconcile { members } => {
                        let allowed = self.project_list_members(&backend, &members)?;
                        value.projects.retain(|id| allowed.contains(id));
                        let present: HashSet<_> = value.projects.iter().cloned().collect();
                        value.projects.extend(
                            members
                                .into_iter()
                                .map(|key| key.project)
                                .filter(|id| !present.contains(id)),
                        );
                    }
                    ProjectListOrderIntent::Move {
                        moved,
                        before,
                        visible,
                    } => {
                        let allowed = self.project_list_members(&backend, &visible)?;
                        let present: HashSet<_> = value.projects.iter().cloned().collect();
                        value.projects.extend(
                            visible
                                .iter()
                                .map(|k| k.project.clone())
                                .filter(|id| !present.contains(id)),
                        );
                        let locate = |key: &ProjectKey, list: &[ProjectId]| {
                            if key.backend != backend || !allowed.contains(&key.project) {
                                return Err(invalid(
                                    "move target is not a visible project of this backend",
                                ));
                            }
                            list.iter()
                                .position(|id| id == &key.project)
                                .ok_or_else(|| {
                                    BackendError::new(
                                        ErrorCode::Conflict,
                                        "move target is absent from saved project list order",
                                    )
                                })
                        };
                        let index = locate(&moved, &value.projects)?;
                        if before.as_ref() == Some(&moved) {
                            return Ok(Vec::new());
                        }
                        value.projects.remove(index);
                        let destination = match before {
                            Some(ref key) => locate(key, &value.projects)?,
                            None => value.projects.len(),
                        };
                        value.projects.insert(destination, moved.project);
                    }
                }
                if original == value {
                    return Ok(Vec::new());
                }
                self.project_order
                    .insert(backend.clone(), Versioned { revision, value });
                vec![Key::ProjectOrder(backend)]
            }
            Patch::Layout {
                workspace,
                expected,
                epoch,
                layout,
            } => {
                let old = self.layout.get(&workspace);
                check_rev(old, expected)?;
                let current = layout_epoch(old, epoch)?;
                if self.cleared(&workspace) {
                    return Err(stale_epoch());
                }
                layout.validate()?;
                if old.is_some_and(|row| row.value.layout == layout) {
                    return Ok(Vec::new());
                }
                self.layout.insert(
                    workspace.clone(),
                    versioned_layout(LayoutRecord {
                        epoch: current,
                        cleared: false,
                        layout,
                    }),
                );
                vec![Key::Layout(workspace)]
            }
            Patch::Inspector {
                ref workspace,
                epoch,
                ..
            }
            | Patch::Disclosure {
                ref workspace,
                epoch,
                ..
            } => {
                let workspace = workspace.clone();
                let old = self.layout.get(&workspace);
                layout_epoch(old, epoch)?;
                if self.cleared(&workspace) {
                    return Err(stale_epoch());
                }
                let mut value = old.map(|v| v.value.clone()).unwrap_or_default();
                let layout = &mut value.layout;
                match patch {
                    Patch::Inspector { page, visible, .. } => {
                        let region = layout
                            .regions
                            .iter_mut()
                            .find(|r| r.id == super::RegionId::Inspector)
                            .ok_or_else(|| invalid("missing inspector"))?;
                        if layout.inspector_page == page
                            && visible.is_none_or(|v| v == region.visible)
                        {
                            return Ok(Vec::new());
                        }
                        layout.inspector_page = page;
                        if let Some(v) = visible {
                            region.visible = v;
                        }
                    }
                    Patch::Disclosure { opened, closed, .. } => {
                        let mut paths: std::collections::BTreeSet<_> =
                            layout.expanded_directories.iter().cloned().collect();
                        for path in closed {
                            paths.remove(&path);
                        }
                        paths.extend(opened);
                        let next: Vec<_> = paths.into_iter().collect();
                        if next == layout.expanded_directories {
                            return Ok(Vec::new());
                        }
                        layout.expanded_directories = next;
                    }
                    _ => unreachable!(),
                }
                value.validate()?;
                self.layout
                    .insert(workspace.clone(), versioned_layout(value));
                vec![Key::Layout(workspace)]
            }
            Patch::ClearWorkspaceReferences { workspace, epoch } => {
                let old = self.layout.get(&workspace);
                layout_epoch(old, epoch)?;
                if self.cleared(&workspace) {
                    return Ok(Vec::new());
                }
                let mut value = old.map(|row| row.value.clone()).unwrap_or_default();
                value.epoch = advance_epoch(epoch)?;
                value.cleared = true;
                value.clear_tabs();
                self.layout
                    .insert(workspace.clone(), versioned_layout(value));
                let mut keys = vec![Key::Layout(workspace.clone())];
                for (window, row) in &mut self.navigation {
                    if row.value.workspace.as_ref() == Some(&workspace) {
                        *row = Versioned {
                            revision,
                            value: Navigation::default(),
                        };
                        keys.push(Key::Navigation(*window));
                    }
                }
                keys
            }
            Patch::EnableWorkspaceLayout { workspace, epoch } => {
                let old = self.layout.get(&workspace);
                layout_epoch(old, epoch)?;
                let Some(old) = old.filter(|row| row.value.cleared) else {
                    return Ok(Vec::new());
                };
                let mut value = old.value.clone();
                value.epoch = advance_epoch(epoch)?;
                value.cleared = false;
                self.layout
                    .insert(workspace.clone(), versioned_layout(value));
                vec![Key::Layout(workspace)]
            }
            Patch::FileView {
                workspace,
                file,
                state,
            } => {
                let old = self.file_views.get(&workspace);
                let mut value = old.map(|row| row.value.clone()).unwrap_or_default();
                if value.files.get(&file) == Some(&state) {
                    return Ok(Vec::new());
                }
                if !value.files.contains_key(&file) && value.files.len() >= MAX_FILE_VIEWS {
                    if let Some(first) = value.files.keys().next().cloned() {
                        value.files.remove(&first);
                    }
                }
                value.files.insert(file, state);
                value.validate()?;
                self.file_views
                    .insert(workspace.clone(), Versioned { revision, value });
                vec![Key::FileViews(workspace)]
            }
        };
        self.revision = revision;
        Ok(keys)
    }

    fn order_members(
        &self,
        project: &ProjectKey,
        members: &[WorkspaceKey],
    ) -> Result<HashSet<WorkspaceId>, BackendError> {
        let mut ids = HashSet::new();
        for key in members {
            if key.backend != project.backend
                || self.cleared(key)
                || !ids.insert(key.workspace.clone())
            {
                return Err(invalid("invalid members for project order"));
            }
        }
        Ok(ids)
    }

    fn project_list_members(
        &self,
        backend: &BackendId,
        members: &[ProjectKey],
    ) -> Result<HashSet<ProjectId>, BackendError> {
        let mut ids = HashSet::new();
        for key in members {
            if &key.backend != backend || !ids.insert(key.project.clone()) {
                return Err(invalid("invalid members for project list order"));
            }
        }
        Ok(ids)
    }
}

fn validate_settings(value: &Settings) -> Result<(), BackendError> {
    if !value.fonts.is_valid() || !value.syntax.is_valid() {
        return Err(invalid("invalid font or syntax theme settings"));
    }
    Ok(())
}

fn check_rev<T>(old: Option<&Versioned<T>>, expected: Revision) -> Result<(), BackendError> {
    if old.map_or(Revision::default(), |row| row.revision) != expected {
        return Err(BackendError::new(
            ErrorCode::Conflict,
            "presentation key revision changed",
        ));
    }
    Ok(())
}

fn layout_epoch(
    old: Option<&Versioned<LayoutRecord>>,
    epoch: LayoutEpoch,
) -> Result<LayoutEpoch, BackendError> {
    let current = old.map_or(LayoutEpoch::default(), |row| row.value.epoch);
    if current != epoch {
        return Err(stale_epoch());
    }
    Ok(current)
}

fn advance_epoch(epoch: LayoutEpoch) -> Result<LayoutEpoch, BackendError> {
    epoch
        .0
        .checked_add(1)
        .map(LayoutEpoch)
        .ok_or_else(|| invalid("layout lifetime epoch exhausted"))
}

fn stale_epoch() -> BackendError {
    BackendError::new(
        ErrorCode::StaleGeneration,
        "local layout reference lifetime changed or is cleared",
    )
}

pub(super) fn invalid(message: &str) -> BackendError {
    BackendError::new(ErrorCode::InvalidInput, message)
}

// JSON objects cannot represent compound identity keys. Encode typed key/value pairs
// in stable order, and reject duplicate keys rather than silently taking the last row.
mod entries {
    use std::{cmp::Ordering, collections::HashMap, hash::Hash};

    use octarium_api::{BackendId, WorkspaceKey};
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

    use super::{ProjectKey, WindowId};

    pub(super) trait EntryKey {
        fn cmp_key(&self, other: &Self) -> Ordering;
    }
    impl EntryKey for WorkspaceKey {
        fn cmp_key(&self, other: &Self) -> Ordering {
            (&self.backend, &self.workspace).cmp(&(&other.backend, &other.workspace))
        }
    }
    impl EntryKey for ProjectKey {
        fn cmp_key(&self, other: &Self) -> Ordering {
            self.cmp(other)
        }
    }
    impl EntryKey for BackendId {
        fn cmp_key(&self, other: &Self) -> Ordering {
            self.cmp(other)
        }
    }
    impl EntryKey for WindowId {
        fn cmp_key(&self, other: &Self) -> Ordering {
            self.cmp(other)
        }
    }

    pub(super) fn serialize<K: EntryKey + Serialize, V: Serialize, S: Serializer>(
        map: &HashMap<K, V>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut entries: Vec<_> = map.iter().collect();
        entries.sort_unstable_by(|a, b| a.0.cmp_key(b.0));
        entries.serialize(serializer)
    }

    pub(super) fn deserialize<
        'de,
        K: Deserialize<'de> + Eq + Hash,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    >(
        deserializer: D,
    ) -> Result<HashMap<K, V>, D::Error> {
        let mut map = HashMap::new();
        for (key, value) in Vec::<(K, V)>::deserialize(deserializer)? {
            if map.insert(key, value).is_some() {
                return Err(de::Error::custom("duplicate presentation record key"));
            }
        }
        Ok(map)
    }
}
