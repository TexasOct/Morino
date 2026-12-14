//! Registry, project, workspace, agent, and session wire summaries.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use octarium_api as api;
use octarium_api::{
    queries::SessionCommand,
    snapshots::{AgentOption, RegistrySnapshot, SessionRecord},
};
use octarium_domain::{
    SessionId,
    session::catalog::{RuntimeState, SessionSummary},
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceId},
};

use super::operations::current_schema;
use crate::{
    error::WireBackendError,
    ids::{WirePath, WireSessionKey, WireWorkspaceKey},
    workspace::naming::WireWorkspaceNaming,
};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRegistrySnapshot {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<WireRegistryVersion>,
    pub projects: Vec<WireProjectMetadata>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub archived_projects: Vec<WirePath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_name: Option<String>,
    pub workspaces: Vec<WireWorkspaceDefinition>,
    pub workspace_naming: HashMap<String, WireWorkspaceNaming>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WireRegistryVersion {
    pub generation: String,
    pub revision: u64,
}

impl From<&RegistrySnapshot> for WireRegistrySnapshot {
    fn from(value: &RegistrySnapshot) -> Self {
        Self {
            version: value.version.as_ref().map(|version| WireRegistryVersion {
                generation: version.generation.clone(),
                revision: version.revision,
            }),
            projects: value
                .projects
                .iter()
                .map(WireProjectMetadata::from)
                .collect(),
            host_name: value.host_name.clone(),
            archived_projects: {
                let mut ids: Vec<_> = value
                    .archived_projects
                    .iter()
                    .map(ProjectId::as_str)
                    .collect();
                ids.sort_unstable();
                ids.into_iter()
                    .map(|id| WirePath::new(id).expect("validated project id"))
                    .collect()
            },
            workspaces: value
                .workspaces
                .iter()
                .map(WireWorkspaceDefinition::from)
                .collect(),
            workspace_naming: value
                .workspace_naming
                .iter()
                .map(|(id, naming)| (id.as_str().to_owned(), WireWorkspaceNaming::from(naming)))
                .collect(),
        }
    }
}

impl WireRegistrySnapshot {
    /// Validate every identity before the registry sees it. A forged id is a
    /// client error, never a daemon panic.
    pub fn to_api(&self) -> Result<RegistrySnapshot, WireBackendError> {
        let mut workspace_naming = HashMap::new();
        let mut workspaces = Vec::with_capacity(self.workspaces.len());
        let mut ids = HashSet::new();
        for definition in &self.workspaces {
            let definition = definition.to_api()?;
            if !ids.insert(definition.id.clone()) {
                return Err(WireBackendError::invalid("duplicate workspace identity"));
            }
            let naming = self
                .workspace_naming
                .get(definition.id.as_str())
                .ok_or_else(|| WireBackendError::invalid("missing workspace naming fence"))?
                .to_api()?;
            workspace_naming.insert(definition.id.clone(), naming);
            workspaces.push(definition);
        }
        if self.workspace_naming.len() != workspace_naming.len() {
            return Err(WireBackendError::invalid("foreign workspace naming fence"));
        }
        let projects = self
            .projects
            .iter()
            .map(WireProjectMetadata::to_api)
            .collect::<Result<Vec<_>, _>>()?;
        let project_ids: HashSet<_> = projects.iter().map(|project| &project.id).collect();
        let mut archived_projects = HashSet::new();
        for path in &self.archived_projects {
            let id = ProjectId::from_persisted_path(path.as_path())
                .map_err(|_| WireBackendError::invalid("invalid archived project identity"))?;
            if !project_ids.contains(&id) || !archived_projects.insert(id) {
                return Err(WireBackendError::invalid(
                    "foreign or duplicate archived project",
                ));
            }
        }
        Ok(RegistrySnapshot {
            version: self
                .version
                .as_ref()
                .map(|version| api::snapshots::RegistryVersion {
                    generation: version.generation.clone(),
                    revision: version.revision,
                }),
            projects,
            archived_projects,
            host_name: self.host_name.clone(),
            workspaces,
            workspace_naming,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireProjectMetadata {
    pub id: WirePath,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl From<&ProjectMetadata> for WireProjectMetadata {
    fn from(value: &ProjectMetadata) -> Self {
        Self {
            id: WirePath::new(value.id.as_str()).expect("validated project id"),
            display_name: value.display_name.clone(),
            description: value.description.clone(),
        }
    }
}

impl WireProjectMetadata {
    pub fn to_api(&self) -> Result<ProjectMetadata, WireBackendError> {
        Ok(ProjectMetadata {
            id: ProjectId::from_persisted_path(self.id.as_path()).map_err(|error| {
                WireBackendError::invalid(format!("project id is not a canonical root: {error}"))
            })?,
            display_name: self.display_name.clone(),
            description: self.description.clone(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireWorkspaceDefinition {
    pub id: String,
    pub project: WirePath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<WirePath>,
    pub name: String,
    pub sessions: Vec<String>,
}

impl From<&WorkspaceDefinition> for WireWorkspaceDefinition {
    fn from(value: &WorkspaceDefinition) -> Self {
        Self {
            id: value.id.as_str().to_owned(),
            project: WirePath::new(value.project_id.as_str()).expect("validated project id"),
            checkout: value
                .checkout
                .as_deref()
                .map(|path| WirePath::from_path(path).expect("validated checkout")),
            name: value.name.clone(),
            sessions: value
                .session_ids
                .iter()
                .map(|session| session.0.clone())
                .collect(),
        }
    }
}

impl WireWorkspaceDefinition {
    /// Registry mutation validates here so a malformed definition becomes an
    /// `invalid_input` result instead of reaching an `expect` in the owner.
    pub fn to_api(&self) -> Result<WorkspaceDefinition, WireBackendError> {
        let id = WorkspaceId::parse(self.id.clone())
            .map_err(|error| WireBackendError::invalid(format!("workspace id: {error}")))?;
        let project_id =
            ProjectId::from_persisted_path(self.project.as_path()).map_err(|error| {
                WireBackendError::invalid(format!("project id is not a canonical root: {error}"))
            })?;
        for session in &self.sessions {
            if session.is_empty() || session.chars().any(char::is_control) {
                return Err(WireBackendError::invalid(
                    "workspace session id is empty or contains a control character",
                ));
            }
        }
        let checkout = self
            .checkout
            .as_ref()
            .map(|path| {
                ProjectId::from_persisted_path(path.as_path())
                    .map(|id| id.as_path().to_path_buf())
                    .map_err(|error| WireBackendError::invalid(format!("checkout root: {error}")))
            })
            .transpose()?;
        Ok(WorkspaceDefinition {
            id,
            project_id,
            checkout,
            name: self.name.clone(),
            session_ids: self
                .sessions
                .iter()
                .map(|session| SessionId::new(session.clone()))
                .collect(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireAgentOption {
    pub key: String,
    pub name: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

impl From<&AgentOption> for WireAgentOption {
    fn from(value: &AgentOption) -> Self {
        Self {
            key: value.key.clone(),
            name: value.name.clone(),
            available: value.available,
            unavailable_reason: value.unavailable_reason.clone(),
        }
    }
}

impl WireAgentOption {
    pub fn to_api(&self) -> AgentOption {
        AgentOption::new(
            self.key.clone(),
            self.name.clone(),
            self.available,
            self.unavailable_reason.clone(),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSessionCommand {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_hint: Option<String>,
    pub source: String,
}

impl From<WireSessionCommand> for SessionCommand {
    fn from(value: WireSessionCommand) -> Self {
        Self {
            name: value.name,
            description: value.description,
            input_hint: value.input_hint,
            source: value.source,
        }
    }
}

impl From<&SessionCommand> for WireSessionCommand {
    fn from(value: &SessionCommand) -> Self {
        Self {
            name: value.name.clone(),
            description: value.description.clone(),
            input_hint: value.input_hint.clone(),
            source: value.source.clone(),
        }
    }
}

impl WireSessionCommand {
    pub fn to_api(&self) -> SessionCommand {
        SessionCommand {
            name: self.name.clone(),
            description: self.description.clone(),
            input_hint: self.input_hint.clone(),
            source: self.source.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireRuntimeState {
    Dormant,
    Starting,
    Idle,
    Running,
    WaitingForInput,
    Retrying,
    Compacting,
    Stopping,
    Crashed { reason: String },
}

impl From<&RuntimeState> for WireRuntimeState {
    fn from(value: &RuntimeState) -> Self {
        match value {
            RuntimeState::Dormant => Self::Dormant,
            RuntimeState::Starting => Self::Starting,
            RuntimeState::Idle => Self::Idle,
            RuntimeState::Running => Self::Running,
            RuntimeState::WaitingForInput => Self::WaitingForInput,
            RuntimeState::Retrying => Self::Retrying,
            RuntimeState::Compacting => Self::Compacting,
            RuntimeState::Stopping => Self::Stopping,
            RuntimeState::Crashed { reason } => Self::Crashed {
                reason: reason.clone(),
            },
        }
    }
}

impl From<&WireRuntimeState> for RuntimeState {
    fn from(value: &WireRuntimeState) -> Self {
        match value {
            WireRuntimeState::Dormant => Self::Dormant,
            WireRuntimeState::Starting => Self::Starting,
            WireRuntimeState::Idle => Self::Idle,
            WireRuntimeState::Running => Self::Running,
            WireRuntimeState::WaitingForInput => Self::WaitingForInput,
            WireRuntimeState::Retrying => Self::Retrying,
            WireRuntimeState::Compacting => Self::Compacting,
            WireRuntimeState::Stopping => Self::Stopping,
            WireRuntimeState::Crashed { reason } => Self::Crashed {
                reason: reason.clone(),
            },
        }
    }
}

/// Display projection of a discovered session. Native display metadata is
/// copied, never used as an execution identity.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSessionSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_file: Option<WirePath>,
    pub workspace_root: WirePath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name_display: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_message: Option<String>,
    pub last_activity: u64,
    pub runtime_state: WireRuntimeState,
    pub unread_activity: bool,
}

impl From<&SessionSummary> for WireSessionSummary {
    fn from(value: &SessionSummary) -> Self {
        Self::with_preview_limit(value, usize::MAX)
    }
}

impl WireSessionSummary {
    pub(crate) fn with_preview_limit(value: &SessionSummary, limit: usize) -> Self {
        Self {
            id: value.id.0.clone(),
            session_file: value.session_file.as_deref().map(|path| {
                WirePath::new(path.to_string_lossy().into_owned()).expect("non-empty path")
            }),
            workspace_root: WirePath::new(value.workspace_root.to_string_lossy().into_owned())
                .expect("non-empty path"),
            name: value.name.clone(),
            name_display: value.name_display.as_deref().map(str::to_owned),
            first_message: value.first_message.as_deref().map(|text| {
                let mut end = text.len().min(limit);
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text[..end].to_owned()
            }),
            last_activity: value.last_activity,
            runtime_state: WireRuntimeState::from(&value.runtime_state),
            unread_activity: value.unread_activity,
        }
    }
}

impl From<&WireSessionSummary> for SessionSummary {
    fn from(value: &WireSessionSummary) -> Self {
        let runtime_state = RuntimeState::from(&value.runtime_state);
        Self {
            id: SessionId::new(value.id.clone()),
            session_file: value.session_file.as_ref().map(|path| path.to_path_buf()),
            workspace_root: value.workspace_root.to_path_buf(),
            name: value.name.clone(),
            name_display: value.name_display.as_deref().map(Arc::from),
            first_message: value.first_message.as_deref().map(Arc::from),
            last_activity: value.last_activity,
            runtime_state,
            unread_activity: value.unread_activity,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireSessionRecord {
    pub key: WireSessionKey,
    pub summary: WireSessionSummary,
}

impl From<&SessionRecord> for WireSessionRecord {
    fn from(value: &SessionRecord) -> Self {
        Self {
            key: WireSessionKey::from(&value.key),
            summary: WireSessionSummary::from(&value.summary),
        }
    }
}

impl WireSessionRecord {
    pub fn to_api(&self) -> Result<SessionRecord, WireBackendError> {
        Ok(SessionRecord {
            key: self.key.to_api()?,
            summary: SessionSummary::from(&self.summary),
        })
    }
}

/// The daemon's answer to `workspace.acquire`/`workspace.poll`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WireWorkspacePoll {
    /// Retained, accepted, still composing. The client asks again.
    Pending { ticket: u64 },
    /// Composed. The client may send business operations for this workspace.
    Ready {
        ticket: u64,
        service: crate::ids::WireServiceId,
        workspace: WireWorkspaceKey,
    },
    Failed {
        ticket: u64,
        error: WireBackendError,
    },
}

/// Resolve a registered project root to its workspace identity.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireWorkspaceResolveRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub root: WirePath,
}

/// Retain (or reattach to) a workspace slot.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireWorkspaceAcquireRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
}

/// Poll a workspace slot retained by `workspace.acquire`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireWorkspacePollRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub ticket: u64,
}

/// Release a workspace slot after its last client operation.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireWorkspaceRetireRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub workspace: WireWorkspaceKey,
}

/// Empty acknowledgement for `workspace.retire`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRetired {
    pub workspace: WireWorkspaceKey,
}

/// Register a project root before any workspace exists.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRegisterProjectRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub root: WirePath,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl WireRegisterProjectRequest {
    pub fn new(
        root: WirePath,
        display_name: impl Into<String>,
        description: Option<String>,
    ) -> Self {
        Self {
            schema: current_schema(),
            root,
            display_name: display_name.into(),
            description,
        }
    }
}

/// The project row a registration produced.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireProjectRegistered {
    pub project: WireProjectMetadata,
}

/// Register the first workspace of a project.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireRegisterWorkspaceRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub definition: WireWorkspaceDefinition,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_base: Option<String>,
}

impl WireRegisterWorkspaceRequest {
    pub fn new(definition: WireWorkspaceDefinition) -> Self {
        Self {
            schema: current_schema(),
            definition,
            worktree_base: None,
        }
    }
}

/// The workspace identity a registration produced.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireWorkspaceRegistered {
    pub workspace: WireWorkspaceKey,
}
