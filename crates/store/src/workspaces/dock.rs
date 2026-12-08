//! Persisted v3 dock snapshots and workspace restore validation.
//! UI owns live geometry; leaf payloads retain their complete original JSON.
use std::{
    collections::{HashMap, HashSet},
    fmt,
    path::{Path, PathBuf},
};

use octarium_agent_protocol::ThinkingLevel;
pub(crate) use octarium_domain::workspace::DOCK_STATE_VERSION;
use octarium_domain::{
    SessionId,
    workspace::{
        DecodedPanelPayload, DesktopLayout, IdentityError, MAX_EXPANDED_PATHS, MAX_LAYOUT_DEPTH,
        MAX_LAYOUT_NODES, MAX_OPEN_TABS, PanelPayloadError, ProjectId, RestorePathError,
        RestoredPathStatus, UnavailableResourceReason, WorkspaceFileId, WorkspaceId,
        WorkspacePanelPayload, WorkspaceRestoreResolver, WorkspaceTabKey, decode_panel_payload,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(test)]
use crate::workspaces::registry::ProjectIdExt as _;
pub(crate) const STACK_PANEL_NAME: &str = "StackPanel";
pub const TAB_PANEL_NAME: &str = "TabPanel";
pub const MAX_SESSION_NAME_BYTES: usize = 256;
pub const MAX_SESSION_DRAFT_BYTES: usize = 64 * 1024;
pub const MAX_SESSION_MODEL_FIELD_BYTES: usize = 256;

#[allow(
    unused_imports,
    reason = "dock facade shared by store domains and tests"
)]
pub(crate) use octarium_domain::workspace::{
    DockSidePlacement, DockSnapshot, PanelSnapshot, PanelSnapshotInfo, SideDockSnapshot,
    encode_open_panel, encode_panel_snapshot,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavigatorMode {
    #[default]
    Sessions,
    Files,
}

/// Per-session presentation retained alongside an open session leaf so a saved
/// dock restores the name, unsubmitted prompt draft, and dormant selection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionWorkspaceState {
    #[serde(default, skip_serializing_if = "SessionHistoryState::is_unknown")]
    pub history: SessionHistoryState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt_draft: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<SessionModelState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_level: Option<ThinkingLevel>,
}

/// Unknown retains legacy records whose history provenance was not captured.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionHistoryState {
    #[default]
    Unknown,
    Pathless,
    Saved(PathBuf),
}

impl SessionHistoryState {
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }
}

/// Model fields needed to seed a saved session's dormant selection without
/// waiting for the Pi catalog to load.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionModelState {
    pub provider: String,
    #[serde(rename = "modelId", alias = "id")]
    pub id: String,
    pub name: String,
    pub reasoning: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceSnapshot {
    pub workspace_id: WorkspaceId,
    pub workspace_root: PathBuf,
    pub dock: DockSnapshot,
    /// Device-local NSH desktop topology; legacy dock remains migration input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_layout: Option<DesktopLayout>,
    #[serde(default)]
    pub navigator_mode: NavigatorMode,
    pub navigator_width: f32,
    pub navigator_visible: bool,
    #[serde(default)]
    pub files_panel_visible: bool,
    #[serde(default = "default_files_panel_width")]
    pub files_panel_width: f32,
    #[serde(default)]
    pub expanded_paths: Vec<WorkspaceFileId>,
    /// Per-session presentation keyed by the session leaf open in this dock.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub sessions: HashMap<SessionId, SessionWorkspaceState>,
}

impl WorkspaceSnapshot {
    pub fn empty(resolver: &impl WorkspaceRestoreResolver) -> Result<Self, IdentityError> {
        Ok(Self::for_workspace(
            resolver.workspace_identity()?,
            resolver.workspace_root(),
        ))
    }

    pub fn for_workspace(workspace_id: WorkspaceId, root: &Path) -> Self {
        Self {
            workspace_id,
            workspace_root: root.to_path_buf(),
            dock: empty_dock_state(),
            desktop_layout: None,
            navigator_mode: NavigatorMode::Sessions,
            navigator_width: 280.0,
            navigator_visible: true,
            files_panel_visible: false,
            files_panel_width: 320.0,
            expanded_paths: Vec::new(),
            sessions: HashMap::new(),
        }
    }
}

pub fn empty_dock_state() -> DockSnapshot {
    DockSnapshot {
        version: Some(DOCK_STATE_VERSION),
        center: PanelSnapshot {
            panel_name: STACK_PANEL_NAME.to_owned(),
            children: Vec::new(),
            info: PanelSnapshotInfo::Stack {
                sizes: Vec::new(),
                axis: 0,
            },
        },
        left_dock: None,
        right_dock: None,
        bottom_dock: None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UnavailableResourceDescriptor {
    pub tab_key: Option<WorkspaceTabKey>,
    pub original_panel: PanelSnapshot,
    pub reason: UnavailableResourceReason,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RestoredTabDescriptor {
    Available(WorkspaceTabKey),
    Unavailable(UnavailableResourceDescriptor),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ValidatedWorkspaceSnapshot {
    snapshot: WorkspaceSnapshot,
    tabs: Vec<RestoredTabDescriptor>,
}

impl ValidatedWorkspaceSnapshot {
    pub fn snapshot(&self) -> &WorkspaceSnapshot {
        &self.snapshot
    }

    pub fn into_snapshot(self) -> WorkspaceSnapshot {
        self.snapshot
    }

    pub fn tabs(&self) -> &[RestoredTabDescriptor] {
        &self.tabs
    }

    pub fn into_dock_state(self) -> DockSnapshot {
        self.snapshot.dock
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkspaceRestoreError {
    UnsupportedDockVersion(Option<usize>),
    WorkspaceIdentityMismatch,
    WorkspaceRootMismatch,
    NavigatorWidthInvalid,
    FilesPanelWidthInvalid,
    TooManyExpandedPaths,
    DuplicateExpandedPath(WorkspaceFileId),
    InvalidExpandedPath(WorkspaceFileId),
    SideDockNotSupported,
    LayoutTooDeep,
    TooManyTabs,
    TooManyLayoutNodes,
    InvalidContainer(String),
    InvalidStack,
    InvalidTabs,
    InvalidLeaf,
    InvalidPanelPayload(String),
    DuplicateLogicalTab(WorkspaceTabKey),
    PathEscapesWorkspace(WorkspaceFileId),
    TooManySessionStates,
    SessionStateWithoutTab(SessionId),
    InvalidSessionState(SessionId),
}

impl fmt::Display for WorkspaceRestoreError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for WorkspaceRestoreError {}

pub struct WorkspaceSnapshotAdapter;

impl WorkspaceSnapshotAdapter {
    pub fn validate_structure(
        snapshot: &WorkspaceSnapshot,
    ) -> Result<Vec<RestoredTabDescriptor>, WorkspaceRestoreError> {
        validate_snapshot(snapshot, None, |_| true)
    }

    pub fn validate_for_restore(
        snapshot: &WorkspaceSnapshot,
        resolver: &dyn WorkspaceRestoreResolver,
        session_available: impl Fn(&SessionId) -> bool,
    ) -> Result<ValidatedWorkspaceSnapshot, WorkspaceRestoreError> {
        let tabs = validate_snapshot(snapshot, Some(resolver), session_available)?;
        let available: HashSet<_> = tabs
            .iter()
            .filter_map(|tab| match tab {
                RestoredTabDescriptor::Available(
                    WorkspaceTabKey::Subagents { session_id }
                    | WorkspaceTabKey::Agent { session_id, .. },
                ) => Some(session_id.clone()),
                _ => None,
            })
            .collect();
        let mut snapshot = snapshot.clone();
        prune_subagent_panels(&mut snapshot.dock, |id| available.contains(id));
        let tabs: Vec<_> = tabs
            .into_iter()
            .filter(|tab| {
                !matches!(
                    tab,
                    RestoredTabDescriptor::Unavailable(UnavailableResourceDescriptor {
                        tab_key: Some(
                            WorkspaceTabKey::Subagents { .. } | WorkspaceTabKey::Agent { .. }
                        ),
                        ..
                    })
                )
            })
            .collect();
        let owners: HashSet<_> = tabs
            .iter()
            .filter_map(|tab| {
                let key = match tab {
                    RestoredTabDescriptor::Available(key) => Some(key),
                    RestoredTabDescriptor::Unavailable(value) => value.tab_key.as_ref(),
                };
                match key {
                    Some(
                        WorkspaceTabKey::Session { session_id }
                        | WorkspaceTabKey::Subagents { session_id }
                        | WorkspaceTabKey::Agent { session_id, .. },
                    ) => Some(session_id),
                    _ => None,
                }
            })
            .collect();
        snapshot.sessions.retain(|id, _| owners.contains(id));
        Ok(ValidatedWorkspaceSnapshot { snapshot, tabs })
    }
}

/// Remove auxiliary leaves whose owner is absent, including empty split groups.
/// Existing non-subagent leaves and their relative geometry remain intact.
pub fn prune_subagent_panels(dock: &mut DockSnapshot, available: impl Fn(&SessionId) -> bool) {
    fn has_missing(node: &PanelSnapshot, available: &impl Fn(&SessionId) -> bool) -> bool {
        if let PanelSnapshotInfo::Panel(value) = &node.info {
            return matches!(decode_panel_payload(value), Ok(DecodedPanelPayload::Known(WorkspacePanelPayload::Subagents(id) | WorkspacePanelPayload::Agent { session_id: id, .. })) if !available(&id));
        }
        node.children
            .iter()
            .any(|child| has_missing(child, available))
    }
    if !has_missing(&dock.center, &available) {
        return;
    }
    fn prune(node: &mut PanelSnapshot, available: &impl Fn(&SessionId) -> bool) -> bool {
        match &mut node.info {
            PanelSnapshotInfo::Panel(value) => !matches!(decode_panel_payload(value),
                Ok(DecodedPanelPayload::Known(WorkspacePanelPayload::Subagents(id) | WorkspacePanelPayload::Agent { session_id: id, .. })) if !available(&id)),
            PanelSnapshotInfo::Tabs { active_index } => {
                let active = *active_index;
                let mut kept = Vec::new();
                node.children = std::mem::take(&mut node.children)
                    .into_iter()
                    .enumerate()
                    .filter_map(|(index, mut child)| {
                        if prune(&mut child, available) {
                            kept.push(index);
                            Some(child)
                        } else {
                            None
                        }
                    })
                    .collect();
                *active_index = kept
                    .iter()
                    .position(|index| *index == active)
                    .or_else(|| kept.iter().rposition(|index| *index < active))
                    .unwrap_or(0);
                !node.children.is_empty()
            }
            PanelSnapshotInfo::Stack { sizes, .. } => {
                let old_sizes = std::mem::take(sizes);
                node.children = std::mem::take(&mut node.children)
                    .into_iter()
                    .zip(old_sizes)
                    .filter_map(|(mut child, size)| {
                        if prune(&mut child, available) {
                            sizes.push(size);
                            Some(child)
                        } else {
                            None
                        }
                    })
                    .collect();
                !node.children.is_empty()
            }
        }
    }
    prune(&mut dock.center, &available);
}

fn validate_snapshot(
    snapshot: &WorkspaceSnapshot,
    resolver: Option<&dyn WorkspaceRestoreResolver>,
    session_available: impl Fn(&SessionId) -> bool,
) -> Result<Vec<RestoredTabDescriptor>, WorkspaceRestoreError> {
    if let Some(layout) = &snapshot.desktop_layout {
        layout
            .validate()
            .map_err(WorkspaceRestoreError::InvalidContainer)?;
    }
    if snapshot.dock.version != Some(DOCK_STATE_VERSION) {
        return Err(WorkspaceRestoreError::UnsupportedDockVersion(
            snapshot.dock.version,
        ));
    }
    ProjectId::from_persisted_path(&snapshot.workspace_root)
        .map_err(|_| WorkspaceRestoreError::WorkspaceRootMismatch)?;
    if let Some(resolver) = resolver {
        if snapshot.workspace_root.as_os_str() != resolver.workspace_root().as_os_str() {
            return Err(WorkspaceRestoreError::WorkspaceRootMismatch);
        }
        if snapshot.workspace_id
            != resolver
                .workspace_identity()
                .map_err(|_| WorkspaceRestoreError::WorkspaceIdentityMismatch)?
        {
            return Err(WorkspaceRestoreError::WorkspaceIdentityMismatch);
        }
    }
    if !snapshot.navigator_width.is_finite()
        || !(120.0..=1200.0).contains(&snapshot.navigator_width)
    {
        return Err(WorkspaceRestoreError::NavigatorWidthInvalid);
    }
    if !snapshot.files_panel_width.is_finite()
        || !(120.0..=1200.0).contains(&snapshot.files_panel_width)
    {
        return Err(WorkspaceRestoreError::FilesPanelWidthInvalid);
    }
    if snapshot.expanded_paths.len() > MAX_EXPANDED_PATHS {
        return Err(WorkspaceRestoreError::TooManyExpandedPaths);
    }
    let mut expanded = HashSet::new();
    for path in &snapshot.expanded_paths {
        if path.as_path().is_absolute() {
            return Err(WorkspaceRestoreError::InvalidExpandedPath(path.clone()));
        }
        if !expanded.insert(path.clone()) {
            return Err(WorkspaceRestoreError::DuplicateExpandedPath(path.clone()));
        }
        if let Some(resolver) = resolver {
            match resolver.restored_path_status(path) {
                Ok(RestoredPathStatus::Directory | RestoredPathStatus::Missing) => {}
                Ok(RestoredPathStatus::File) | Err(_) => {
                    return Err(WorkspaceRestoreError::InvalidExpandedPath(path.clone()));
                }
            }
        }
    }
    if snapshot.dock.left_dock.is_some()
        || snapshot.dock.right_dock.is_some()
        || snapshot.dock.bottom_dock.is_some()
    {
        return Err(WorkspaceRestoreError::SideDockNotSupported);
    }
    if !matches!(snapshot.dock.center.info, PanelSnapshotInfo::Stack { .. }) {
        return Err(WorkspaceRestoreError::InvalidContainer(
            snapshot.dock.center.panel_name.clone(),
        ));
    }

    let mut context = ValidationContext {
        resolver,
        session_available: &session_available,
        keys: HashSet::new(),
        tabs: Vec::new(),
        panel_count: 0,
        node_count: 0,
    };
    validate_node(&snapshot.dock.center, 0, &mut context)?;
    validate_session_states(snapshot, &context.tabs)?;
    Ok(context.tabs)
}

/// A saved session state must belong to a session leaf in the same dock and
/// keep bounded, control-free fields.
fn validate_session_states(
    snapshot: &WorkspaceSnapshot,
    tabs: &[RestoredTabDescriptor],
) -> Result<(), WorkspaceRestoreError> {
    if snapshot.sessions.len() > MAX_OPEN_TABS {
        return Err(WorkspaceRestoreError::TooManySessionStates);
    }
    let mut open = HashSet::new();
    for tab in tabs {
        let key = match tab {
            RestoredTabDescriptor::Available(key) => Some(key),
            RestoredTabDescriptor::Unavailable(descriptor) => descriptor.tab_key.as_ref(),
        };
        if let Some(
            WorkspaceTabKey::Session { session_id }
            | WorkspaceTabKey::Subagents { session_id }
            | WorkspaceTabKey::Agent { session_id, .. },
        ) = key
        {
            open.insert(session_id);
        }
    }
    for (session_id, state) in &snapshot.sessions {
        if !open.contains(session_id) {
            return Err(WorkspaceRestoreError::SessionStateWithoutTab(
                session_id.clone(),
            ));
        }
        let valid_name = state.name.as_ref().is_none_or(|name| {
            !name.is_empty()
                && name.len() <= MAX_SESSION_NAME_BYTES
                && !name.chars().any(char::is_control)
        });
        let valid_draft = state.prompt_draft.len() <= MAX_SESSION_DRAFT_BYTES;
        let valid_model = state.model.as_ref().is_none_or(|model| {
            valid_session_field(&model.provider) && valid_session_field(&model.id)
        });
        let valid_thinking = state
            .thinking_level
            .as_ref()
            .is_none_or(|level| valid_session_field(level.as_str()));
        let valid_history = match &state.history {
            SessionHistoryState::Saved(path) => {
                path.is_absolute()
                    && path.to_str().is_some_and(|value| {
                        value.len() <= 4096 && !value.chars().any(char::is_control)
                    })
            }
            SessionHistoryState::Unknown | SessionHistoryState::Pathless => true,
        };
        if !(valid_name && valid_draft && valid_model && valid_thinking && valid_history) {
            return Err(WorkspaceRestoreError::InvalidSessionState(
                session_id.clone(),
            ));
        }
    }
    Ok(())
}

fn valid_session_field(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SESSION_MODEL_FIELD_BYTES
        && !value.chars().any(char::is_control)
}

fn default_files_panel_width() -> f32 {
    320.0
}

struct ValidationContext<'a, F> {
    resolver: Option<&'a dyn WorkspaceRestoreResolver>,
    session_available: &'a F,
    keys: HashSet<WorkspaceTabKey>,
    tabs: Vec<RestoredTabDescriptor>,
    panel_count: usize,
    node_count: usize,
}

fn validate_node<F: Fn(&SessionId) -> bool>(
    node: &PanelSnapshot,
    depth: usize,
    context: &mut ValidationContext<'_, F>,
) -> Result<(), WorkspaceRestoreError> {
    if depth > MAX_LAYOUT_DEPTH {
        return Err(WorkspaceRestoreError::LayoutTooDeep);
    }
    // Count layout containers, not terminal tabs: terminal count is unrestricted.
    // Resource payloads and non-terminal tab counts are validated separately.
    if !matches!(node.info, PanelSnapshotInfo::Panel(_)) {
        context.node_count += 1;
        if context.node_count > MAX_LAYOUT_NODES {
            return Err(WorkspaceRestoreError::TooManyLayoutNodes);
        }
    }
    match &node.info {
        PanelSnapshotInfo::Stack { sizes, axis } => {
            if node.panel_name != STACK_PANEL_NAME {
                return Err(WorkspaceRestoreError::InvalidContainer(
                    node.panel_name.clone(),
                ));
            }
            if (*axis != 0 && *axis != 1)
                || sizes.len() != node.children.len()
                || sizes.iter().any(|size| !size.is_finite() || *size < 0.0)
            {
                return Err(WorkspaceRestoreError::InvalidStack);
            }
            for child in &node.children {
                if matches!(child.info, PanelSnapshotInfo::Panel(_)) {
                    return Err(WorkspaceRestoreError::InvalidStack);
                }
                validate_node(child, depth + 1, context)?;
            }
        }
        PanelSnapshotInfo::Tabs { active_index } => {
            if node.panel_name != TAB_PANEL_NAME {
                return Err(WorkspaceRestoreError::InvalidContainer(
                    node.panel_name.clone(),
                ));
            }
            if (node.children.is_empty() && *active_index != 0)
                || (!node.children.is_empty() && *active_index >= node.children.len())
            {
                return Err(WorkspaceRestoreError::InvalidTabs);
            }
            for child in &node.children {
                if !matches!(child.info, PanelSnapshotInfo::Panel(_)) {
                    return Err(WorkspaceRestoreError::InvalidTabs);
                }
                validate_node(child, depth + 1, context)?;
            }
        }
        PanelSnapshotInfo::Panel(value) => {
            if !node.children.is_empty() {
                return Err(WorkspaceRestoreError::InvalidLeaf);
            }
            if node.panel_name.is_empty()
                || node.panel_name.len() > 128
                || node.panel_name.chars().any(char::is_control)
                || node.panel_name == STACK_PANEL_NAME
                || node.panel_name == TAB_PANEL_NAME
            {
                return Err(WorkspaceRestoreError::InvalidLeaf);
            }
            let decoded = decode_panel_payload(value)
                .map_err(|error| WorkspaceRestoreError::InvalidPanelPayload(error.to_string()))?;
            if !matches!(
                &decoded,
                DecodedPanelPayload::Known(
                    WorkspacePanelPayload::Terminal(_)
                        | WorkspacePanelPayload::ManagedTerminal { .. }
                )
            ) {
                context.panel_count += 1;
                if context.panel_count > MAX_OPEN_TABS {
                    return Err(WorkspaceRestoreError::TooManyTabs);
                }
            }
            match decoded {
                DecodedPanelPayload::Known(payload) => {
                    if node.panel_name != payload.panel_name() {
                        return Err(WorkspaceRestoreError::InvalidPanelPayload(
                            PanelPayloadError::PanelNameMismatch.to_string(),
                        ));
                    }
                    let key = match (&payload, context.resolver) {
                        (WorkspacePanelPayload::File(path), Some(resolver)) => {
                            match resolver.canonical_file_identity(path) {
                                Ok(resolved) => WorkspaceTabKey::file(resolved),
                                // A directory keeps the stored identity; the
                                // tab is reported unavailable instead.
                                Err(RestorePathError::Unreadable(_)) => payload.key(),
                                Err(_) => {
                                    return Err(WorkspaceRestoreError::PathEscapesWorkspace(
                                        path.clone(),
                                    ));
                                }
                            }
                        }
                        _ => payload.key(),
                    };
                    if !context.keys.insert(key.clone()) {
                        return Err(WorkspaceRestoreError::DuplicateLogicalTab(key));
                    }
                    let reason = match &payload {
                        WorkspacePanelPayload::Session(session_id)
                        | WorkspacePanelPayload::Subagents(session_id)
                        | WorkspacePanelPayload::Agent { session_id, .. }
                            if !(context.session_available)(session_id) =>
                        {
                            Some(UnavailableResourceReason::MissingSession)
                        }
                        WorkspacePanelPayload::File(path) => match context.resolver {
                            Some(resolver) => match resolver.restored_path_status(path) {
                                Ok(RestoredPathStatus::File) => None,
                                Ok(RestoredPathStatus::Missing) => {
                                    Some(UnavailableResourceReason::MissingFile)
                                }
                                Ok(RestoredPathStatus::Directory) => {
                                    Some(UnavailableResourceReason::FileIsNotRegular)
                                }
                                Err(_) => {
                                    return Err(WorkspaceRestoreError::PathEscapesWorkspace(
                                        path.clone(),
                                    ));
                                }
                            },
                            None => None,
                        },
                        _ => None,
                    };
                    if let Some(reason) = reason {
                        context.tabs.push(RestoredTabDescriptor::Unavailable(
                            UnavailableResourceDescriptor {
                                tab_key: Some(key),
                                original_panel: node.clone(),
                                reason,
                            },
                        ));
                    } else {
                        context.tabs.push(RestoredTabDescriptor::Available(key));
                    }
                }
                DecodedPanelPayload::Unknown { kind, raw } => {
                    if let (Some(resolver), Some(path)) =
                        (context.resolver, raw.get("path").and_then(Value::as_str))
                    {
                        let path = WorkspaceFileId::new(path).map_err(|error| {
                            WorkspaceRestoreError::InvalidPanelPayload(error.to_string())
                        })?;
                        resolver
                            .restored_path_status(&path)
                            .map_err(|_| WorkspaceRestoreError::PathEscapesWorkspace(path))?;
                    }
                    context.tabs.push(RestoredTabDescriptor::Unavailable(
                        UnavailableResourceDescriptor {
                            tab_key: None,
                            original_panel: node.clone(),
                            reason: UnavailableResourceReason::UnknownPanel {
                                panel_name: node.panel_name.clone(),
                                kind,
                            },
                        },
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod open_panel_tests {
    use super::*;

    #[test]
    fn an_unmodelled_kind_round_trips_as_unknown() {
        let fields = serde_json::json!({"value": 3});
        let panel =
            encode_open_panel("future-widget", fields.as_object().unwrap().clone()).unwrap();
        let PanelSnapshotInfo::Panel(value) = &panel.info else {
            panic!("open panels are panel snapshots");
        };
        match decode_panel_payload(value).unwrap() {
            DecodedPanelPayload::Unknown { kind, .. } => assert_eq!(kind, "future-widget"),
            other => panic!("expected an unknown kind, got {other:?}"),
        }
    }

    #[test]
    fn an_invalid_kind_is_rejected_before_writing() {
        assert!(encode_open_panel("", Default::default()).is_err());
        assert!(encode_open_panel("bad\nkind", Default::default()).is_err());
    }
}
