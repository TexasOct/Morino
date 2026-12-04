//! The closed business catalog: queries, commands, results and their receipts.
//!
//! Each enum is the authoritative list of what a client may ask for. A variant
//! the daemon does not serve is answered with `Unsupported`, never with a
//! fabricated success.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use octarium_api as api;
use octarium_api::{
    queries::{Query, QueryResult, SessionCommand},
    snapshots::{AgentOption, RegistrySnapshot, SessionRecord},
};
use octarium_domain::{
    SessionId,
    session::catalog::{RuntimeState, SessionSummary},
    workspace::{ProjectId, ProjectMetadata, WorkspaceDefinition, WorkspaceFileId, WorkspaceId},
};

use crate::{
    error::WireBackendError,
    files::{
        WireDirectoryEntry, WireFileFingerprint, WireFileLoaded, WireFileStat, WireLineEnding,
        WirePreview, WireSaveTarget,
    },
    ids::{
        WireBackendId, WireFileKey, WirePath, WirePreparationToken, WireRequestId, WireServiceId,
        WireSessionKey, WireTerminalAgentSnapshot, WireWorkspaceFileId, WireWorkspaceKey,
    },
    lifecycle::{
        WireProjectAgentSettings, WireRetainedOutcome, WireRuntimeLease, WireSettingsSnapshot,
    },
    session::{
        WireDeliveryReceipt, WireExtensionAnswer, WireMessageKey, WirePermissionDecision,
        WirePromptMode, WireQueueItemAction, WireQueueItemId, WireQueueRecoveryKey,
        WireReleasePreparation, WireSessionSnapshot,
    },
    workspace::naming::WireWorkspaceNaming,
};

/// Operation names a client sends. Names stay in one place so both halves of
/// the socket agree without the protocol crate knowing the business catalog.
pub const OPERATION_QUERY: &str = "backend.query";
pub const OPERATION_COMMAND: &str = "backend.command";
pub const OPERATION_WORKSPACE_ACQUIRE: &str = "workspace.acquire";
/// Acquire and release are fenced against stale jobs after origin teardown.
pub const FEATURE_SHARED_WORKSPACE_OBSERVATION: &str = "workspace.observation.shared.v1";
pub const OPERATION_WORKSPACE_POLL: &str = "workspace.poll";
pub const OPERATION_WORKSPACE_RETIRE: &str = "workspace.retire";
/// Drop one observation lease without stopping daemon-owned execution.
pub const OPERATION_WORKSPACE_RELEASE: &str = "workspace.release";
pub const OPERATION_WORKSPACE_RESOLVE: &str = "workspace.resolve";
pub const OPERATION_BOOTSTRAP: &str = "backend.bootstrap";
pub const OPERATION_REGISTRY_REGISTER_PROJECT: &str = "registry.register_project";
pub const OPERATION_REGISTRY_PROJECT_BRANCHES: &str = "registry.project_branches";
pub const OPERATION_REGISTRY_REGISTER_WORKSPACE: &str = "registry.register_workspace";
pub const OPERATION_REGISTRY_COMMAND: &str = "registry.command";

/// Registry mutation before any workspace has been selected. The daemon
/// safelists non-runtime commands; no synthetic workspace identity is needed.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WireRegistryCommandRequest {
    pub schema: u32,
    pub command: WireCommand,
}

/// A query request: the schema travels with the payload so a peer refuses a
/// version it cannot interpret instead of mis-decoding it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireQueryRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub workspace: crate::ids::WireWorkspaceKey,
    pub query: WireQuery,
}

/// A command request. Same schema discipline as [`WireQueryRequest`].
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WireCommandRequest {
    #[serde(default = "current_schema")]
    pub schema: u32,
    pub workspace: crate::ids::WireWorkspaceKey,
    pub command: WireCommand,
    /// Exact connection-owned responding epoch captured when a decision is
    /// submitted, not when an asynchronous command worker sends it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_grant: Option<u64>,
    /// Exact independent recovery consumer, captured at submission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_grant: Option<u64>,
}

fn current_schema() -> u32 {
    crate::WIRE_SCHEMA_VERSION
}

impl WireQueryRequest {
    pub fn new(workspace: crate::ids::WireWorkspaceKey, query: WireQuery) -> Self {
        Self {
            schema: current_schema(),
            workspace,
            query,
        }
    }
}

impl WireCommandRequest {
    pub fn new(workspace: crate::ids::WireWorkspaceKey, command: WireCommand) -> Self {
        Self {
            schema: current_schema(),
            workspace,
            command,
            permission_grant: None,
            recovery_grant: None,
        }
    }

    pub fn check_schema(&self) -> Result<(), WireBackendError> {
        check(self.schema)
    }
}

impl WireQueryRequest {
    pub fn check_schema(&self) -> Result<(), WireBackendError> {
        check(self.schema)
    }
}

fn check(schema: u32) -> Result<(), WireBackendError> {
    crate::check_schema(schema)
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireQuery {
    Registry,
    Agents,
    DiscoverSessions {
        workspace: WireWorkspaceKey,
    },
    SessionCommands {
        session: WireSessionKey,
    },
    SessionCommandCatalog {
        session: WireSessionKey,
    },
    ResolveFile {
        workspace: WireWorkspaceKey,
        path: WireWorkspaceFileId,
    },
    ListDirectory {
        workspace: WireWorkspaceKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<WireWorkspaceFileId>,
    },
    PreviewFile {
        file: WireFileKey,
    },
    LoadFile {
        file: WireFileKey,
        generation: u64,
    },
    StatFile {
        file: WireFileKey,
        generation: u64,
    },
    TerminalAgents {
        workspace: WireWorkspaceKey,
    },
    ProjectAgentSettings {
        project: WirePath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
    },
    Session {
        session: WireSessionKey,
    },
    History {
        session: WireSessionKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since: Option<String>,
    },
    SessionHistoryAround {
        target: WireMessageKey,
    },
    SessionHistoryPage {
        session: WireSessionKey,
        before: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        strict_anchor: bool,
    },
    PreviewSessionHistory {
        session: WireSessionKey,
        source: WirePath,
    },
    Settings {
        session: WireSessionKey,
    },
    ValidateWorkspaceRelease {
        token: WirePreparationToken,
    },
    WorkspaceReleaseProgress {
        token: WirePreparationToken,
    },
    RequestOutcome {
        request: WireRequestId,
    },
}

impl TryFrom<WireQuery> for Query {
    type Error = WireBackendError;

    fn try_from(value: WireQuery) -> Result<Self, Self::Error> {
        Ok(match value {
            WireQuery::Registry => Query::Registry,
            WireQuery::Agents => Query::Agents,
            WireQuery::DiscoverSessions { workspace } => Query::DiscoverSessions {
                workspace: workspace.to_api()?,
            },
            WireQuery::SessionCommands { session } => Query::SessionCommands {
                session: session.to_api()?,
            },
            WireQuery::SessionCommandCatalog { session } => Query::SessionCommandCatalog {
                session: session.to_api()?,
            },
            WireQuery::ResolveFile { workspace, path } => Query::ResolveFile {
                workspace: workspace.to_api()?,
                path: WorkspaceFileId::new(path.as_str())
                    .map_err(|error| WireBackendError::invalid(format!("path: {error}")))?,
            },
            WireQuery::ListDirectory { workspace, path } => Query::ListDirectory {
                workspace: workspace.to_api()?,
                path: path
                    .map(|path| WorkspaceFileId::new(path.as_str()))
                    .transpose()
                    .map_err(|error| WireBackendError::invalid(format!("path: {error}")))?,
            },
            WireQuery::PreviewFile { file } => Query::PreviewFile {
                file: file.to_api()?,
            },
            WireQuery::LoadFile { file, generation } => Query::LoadFile {
                file: file.to_api()?,
                generation,
            },
            WireQuery::StatFile { file, generation } => Query::StatFile {
                file: file.to_api()?,
                generation,
            },
            WireQuery::TerminalAgents { workspace } => Query::TerminalAgents {
                workspace: workspace.to_api()?,
            },
            WireQuery::ProjectAgentSettings { project, agent } => Query::ProjectAgentSettings {
                project: project_id(&project)?,
                agent,
            },
            WireQuery::Session { session } => Query::Session {
                session: session.to_api()?,
            },
            WireQuery::History { session, since } => Query::History {
                session: session.to_api()?,
                since,
            },
            WireQuery::SessionHistoryAround { target } => Query::SessionHistoryAround {
                target: target.to_api()?,
            },
            WireQuery::SessionHistoryPage {
                session,
                before,
                anchor,
                strict_anchor,
            } => Query::SessionHistoryPage {
                session: session.to_api()?,
                before,
                anchor,
                strict_anchor,
            },
            WireQuery::PreviewSessionHistory { session, source } => Query::PreviewSessionHistory {
                session: session.to_api()?,
                source: source.as_path().to_path_buf(),
            },
            WireQuery::Settings { session } => Query::Settings {
                session: session.to_api()?,
            },
            WireQuery::ValidateWorkspaceRelease { token } => Query::ValidateWorkspaceRelease {
                token: token.to_api()?,
            },
            WireQuery::WorkspaceReleaseProgress { token } => Query::WorkspaceReleaseProgress {
                token: token.to_api()?,
            },
            WireQuery::RequestOutcome { request } => Query::RequestOutcome {
                request: request.to_api()?,
            },
        })
    }
}

impl TryFrom<&Query> for WireQuery {
    type Error = WireBackendError;

    fn try_from(value: &Query) -> Result<Self, Self::Error> {
        Ok(match value {
            Query::Registry => Self::Registry,
            Query::Agents => Self::Agents,
            Query::DiscoverSessions { workspace } => Self::DiscoverSessions {
                workspace: WireWorkspaceKey::from(workspace),
            },
            Query::SessionCommands { session } => Self::SessionCommands {
                session: WireSessionKey::from(session),
            },
            Query::SessionCommandCatalog { session } => Self::SessionCommandCatalog {
                session: WireSessionKey::from(session),
            },
            Query::ResolveFile { workspace, path } => Self::ResolveFile {
                workspace: WireWorkspaceKey::from(workspace),
                path: WireWorkspaceFileId::from_api(path)?,
            },
            Query::ListDirectory { workspace, path } => Self::ListDirectory {
                workspace: WireWorkspaceKey::from(workspace),
                path: path
                    .as_ref()
                    .map(WireWorkspaceFileId::from_api)
                    .transpose()?,
            },
            Query::PreviewFile { file } => Self::PreviewFile {
                file: WireFileKey::from(file),
            },
            Query::LoadFile { file, generation } => Self::LoadFile {
                file: WireFileKey::from(file),
                generation: *generation,
            },
            Query::StatFile { file, generation } => Self::StatFile {
                file: WireFileKey::from(file),
                generation: *generation,
            },
            Query::TerminalAgents { workspace } => Self::TerminalAgents {
                workspace: WireWorkspaceKey::from(workspace),
            },
            Query::ProjectAgentSettings { project, agent } => Self::ProjectAgentSettings {
                project: wire_project_path(project)?,
                agent: agent.clone(),
            },
            Query::Session { session } => Self::Session {
                session: WireSessionKey::from(session),
            },
            Query::SessionHistoryAround { target } => Self::SessionHistoryAround {
                target: target.into(),
            },
            Query::History { session, since } => Self::History {
                session: WireSessionKey::from(session),
                since: since.clone(),
            },
            Query::SessionHistoryPage {
                session,
                before,
                anchor,
                strict_anchor,
            } => Self::SessionHistoryPage {
                session: session.into(),
                before: before.clone(),
                anchor: anchor.clone(),
                strict_anchor: *strict_anchor,
            },
            Query::PreviewSessionHistory { session, source } => {
                Self::PreviewSessionHistory {
                    session: WireSessionKey::from(session),
                    source: WirePath::new(source.to_str().ok_or_else(|| {
                        WireBackendError::invalid("history source is not UTF-8")
                    })?)?,
                }
            }
            Query::Settings { session } => Self::Settings {
                session: WireSessionKey::from(session),
            },
            Query::CheckWorkspaceArchive => {
                return Err(WireBackendError::invalid("daemon-local query"));
            }
            Query::ValidateWorkspaceRelease { token } => Self::ValidateWorkspaceRelease {
                token: WirePreparationToken::from(token),
            },
            Query::WorkspaceReleaseProgress { token } => Self::WorkspaceReleaseProgress {
                token: WirePreparationToken::from(token),
            },
            Query::RequestOutcome { request } => Self::RequestOutcome {
                request: WireRequestId::from(request),
            },
        })
    }
}

fn wire_project_path(project: &ProjectId) -> Result<WirePath, WireBackendError> {
    WirePath::new(
        project
            .as_path()
            .to_str()
            .ok_or_else(|| WireBackendError::invalid("project path is not UTF-8"))?,
    )
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum WireQueryResult {
    Registry(WireRegistrySnapshot),
    Agents(Vec<WireAgentOption>),
    Sessions(Vec<WireSessionRecord>),
    SessionCommands(Vec<String>),
    SessionCommandCatalog(Vec<WireSessionCommand>),
    FileResolved(WireFileKey),
    Directory(Vec<WireDirectoryEntry>),
    Preview(WirePreview),
    FileLoaded(WireFileLoaded),
    FileStat(WireFileStat),
    TerminalAgents(Vec<WireTerminalAgentSnapshot>),
    ProjectAgentSettings(WireProjectAgentSettings),
    Session(Box<WireSessionSnapshot>),
    History(crate::conversation::WireHistoryBatch),
    SessionHistoryPreview(crate::conversation::WireSessionHistoryPreview),
    SessionHistoryPage(crate::conversation::WireSessionHistoryPage),
    Settings(WireSettingsSnapshot),
    ReleaseValidated(WireReleasePreparation),
    ReleaseProgress(crate::session::WireReleaseProgress),
    RequestOutcome(WireRetainedOutcome),
}

/// Serialize-only view for large history replies, avoiding full DTO clones.
#[derive(serde::Serialize)]
#[serde(transparent)]
pub struct BorrowedQueryResult<'a>(BorrowedQueryResultKind<'a>);

#[derive(serde::Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum BorrowedQueryResultKind<'a> {
    History(crate::conversation::BorrowedHistoryBatch<'a>),
    SessionHistoryPage(crate::conversation::BorrowedSessionHistoryPage<'a>),
}

impl<'a> BorrowedQueryResult<'a> {
    pub fn history(batch: &'a octarium_domain::session::history::HistoryBatch) -> Self {
        Self(BorrowedQueryResultKind::History(batch.into()))
    }

    pub fn session_history_page(page: &'a api::SessionHistoryPage) -> Self {
        Self(BorrowedQueryResultKind::SessionHistoryPage(page.into()))
    }
}

impl TryFrom<&QueryResult> for WireQueryResult {
    type Error = WireBackendError;

    fn try_from(value: &QueryResult) -> Result<Self, Self::Error> {
        Ok(match value {
            QueryResult::Registry(registry) => Self::Registry(WireRegistrySnapshot::from(registry)),
            QueryResult::Agents(agents) => {
                Self::Agents(agents.iter().map(WireAgentOption::from).collect())
            }
            QueryResult::Sessions(records) => {
                Self::Sessions(records.iter().map(WireSessionRecord::from).collect())
            }
            QueryResult::SessionCommands(commands) => Self::SessionCommands(commands.clone()),
            QueryResult::SessionCommandCatalog(commands) => {
                Self::SessionCommandCatalog(commands.iter().map(WireSessionCommand::from).collect())
            }
            QueryResult::FileResolved(file) => Self::FileResolved(WireFileKey::from(file)),
            QueryResult::Directory(entries) => {
                Self::Directory(entries.iter().map(WireDirectoryEntry::from).collect())
            }
            QueryResult::Preview(preview) => Self::Preview(WirePreview::from(preview)),
            QueryResult::FileLoaded { generation, text } => {
                Self::FileLoaded(WireFileLoaded::from_api(*generation, text))
            }
            QueryResult::FileStat {
                file,
                generation,
                fingerprint,
            } => Self::FileStat(WireFileStat::from_api(file, *generation, fingerprint)),
            QueryResult::TerminalAgents(states) => Self::TerminalAgents(
                states
                    .iter()
                    .map(|state| WireTerminalAgentSnapshot::from_api(state))
                    .collect::<Result<_, _>>()?,
            ),
            QueryResult::ProjectAgentSettings(settings) => {
                Self::ProjectAgentSettings(WireProjectAgentSettings::from(&**settings))
            }
            QueryResult::Session(snapshot) => {
                Self::Session(Box::new(WireSessionSnapshot::try_from(snapshot.as_ref())?))
            }
            QueryResult::History(batch) => Self::History(batch.into()),
            QueryResult::SessionHistoryPage(page) => Self::SessionHistoryPage(page.as_ref().into()),
            QueryResult::SessionHistoryPreview(preview) => {
                Self::SessionHistoryPreview(preview.as_ref().try_into()?)
            }
            QueryResult::Settings(settings) => {
                Self::Settings(WireSettingsSnapshot::from(&**settings))
            }
            QueryResult::WorkspaceArchiveReady => {
                return Err(WireBackendError::invalid("daemon-local query result"));
            }
            QueryResult::ReleaseValidated(preparation) => {
                Self::ReleaseValidated(WireReleasePreparation::try_from(preparation)?)
            }
            QueryResult::ReleaseProgress(progress) => {
                Self::ReleaseProgress(crate::session::WireReleaseProgress::try_from(progress)?)
            }
            QueryResult::RequestOutcome(outcome) => {
                Self::RequestOutcome(WireRetainedOutcome::try_from(outcome)?)
            }
        })
    }
}

impl TryFrom<WireQueryResult> for QueryResult {
    type Error = WireBackendError;

    fn try_from(value: WireQueryResult) -> Result<Self, Self::Error> {
        Ok(match value {
            WireQueryResult::Registry(registry) => QueryResult::Registry(registry.to_api()?),
            WireQueryResult::Agents(agents) => {
                QueryResult::Agents(agents.into_iter().map(|value| value.to_api()).collect())
            }
            WireQueryResult::Sessions(records) => QueryResult::Sessions(
                records
                    .into_iter()
                    .map(|record| record.to_api())
                    .collect::<Result<_, _>>()?,
            ),
            WireQueryResult::SessionCommands(commands) => QueryResult::SessionCommands(commands),
            WireQueryResult::SessionCommandCatalog(commands) => QueryResult::SessionCommandCatalog(
                commands.into_iter().map(|value| value.to_api()).collect(),
            ),
            WireQueryResult::FileResolved(file) => QueryResult::FileResolved(file.to_api()?),
            WireQueryResult::Directory(entries) => QueryResult::Directory(
                entries
                    .into_iter()
                    .map(|entry| entry.to_api())
                    .collect::<Result<_, _>>()?,
            ),
            WireQueryResult::Preview(preview) => QueryResult::Preview((&preview).into()),
            WireQueryResult::FileLoaded(loaded) => QueryResult::FileLoaded {
                generation: loaded.generation,
                text: api::files::EditableText {
                    file: loaded.file.to_api()?,
                    text: loaded.text,
                    fingerprint: (&loaded.fingerprint).into(),
                    line_ending: loaded.line_ending.into(),
                    logical_lines: loaded.logical_lines,
                },
            },
            WireQueryResult::FileStat(stat) => QueryResult::FileStat {
                file: stat.file.to_api()?,
                generation: stat.generation,
                fingerprint: (&stat.fingerprint).into(),
            },
            WireQueryResult::TerminalAgents(states) => QueryResult::TerminalAgents(
                states
                    .into_iter()
                    .map(|state| state.to_api().map(Arc::new))
                    .collect::<Result<_, _>>()?,
            ),
            WireQueryResult::ProjectAgentSettings(settings) => {
                QueryResult::ProjectAgentSettings(Box::new(settings.to_api()?))
            }
            WireQueryResult::Session(snapshot) => QueryResult::Session(Box::new(
                api::snapshots::SessionSnapshot::try_from(*snapshot)?,
            )),
            WireQueryResult::History(batch) => QueryResult::History(batch.into()),
            WireQueryResult::SessionHistoryPage(page) => {
                QueryResult::SessionHistoryPage(Arc::new(page.try_into()?))
            }
            WireQueryResult::SessionHistoryPreview(preview) => {
                QueryResult::SessionHistoryPreview(Arc::new(preview.try_into()?))
            }
            WireQueryResult::Settings(settings) => {
                QueryResult::Settings(Box::new(settings.to_api()?))
            }
            WireQueryResult::ReleaseValidated(preparation) => QueryResult::ReleaseValidated(
                api::commands::ReleasePreparation::try_from(preparation)?,
            ),
            WireQueryResult::ReleaseProgress(progress) => {
                QueryResult::ReleaseProgress(api::snapshots::ReleaseProgress::try_from(progress)?)
            }
            WireQueryResult::RequestOutcome(outcome) => {
                QueryResult::RequestOutcome(outcome.to_api()?)
            }
        })
    }
}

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

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireCommand {
    OpenSession {
        session: WireSessionKey,
    },
    CreateSession {
        workspace: WireWorkspaceKey,
    },
    RenameSession {
        session: WireSessionKey,
        name: String,
        expected_service: WireServiceId,
        expected_opening_incarnation: u64,
    },
    SetSessionTitle {
        session: WireSessionKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Persists the service-owned read position, not client-local UI progress.
    MarkRead {
        service: WireServiceId,
        through: WireMessageKey,
    },
    ArchiveSession {
        session: WireSessionKey,
        archived_at: u64,
    },
    RestoreSession {
        session: WireSessionKey,
    },
    SaveFile {
        file: WireFileKey,
        generation: u64,
        text: String,
        line_ending: WireLineEnding,
        target: WireSaveTarget,
    },
    RegisterProject {
        root: WirePath,
        display_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    UpdateProject {
        project: WireProjectMetadata,
    },
    RenameProject {
        backend: WireBackendId,
        project: WirePath,
        expected_generation: String,
        expected_revision: u64,
        name: String,
    },
    SetProjectAgent {
        project: WirePath,
        agent: String,
    },
    RemoveProject {
        project: WirePath,
    },
    RegisterWorkspace {
        definition: WireWorkspaceDefinition,
    },
    UpdateWorkspace {
        definition: WireWorkspaceDefinition,
    },
    RenameWorkspace {
        workspace: WireWorkspaceKey,
        expected_revision: u64,
        name: String,
    },
    RemoveWorkspace {
        workspace: WireWorkspaceKey,
    },
    FlushPersistence,
    ClaimQueueRecovery {
        key: WireQueueRecoveryKey,
    },
    AcknowledgeQueueRecovery {
        key: WireQueueRecoveryKey,
        claim: WireRequestId,
    },
    OpenSessionAt {
        session: WireSessionKey,
        source: crate::session::WireSessionOpenSource,
        workspace_root: WirePath,
    },
    OpenSessionInitialized {
        session: WireSessionKey,
        source: crate::session::WireSessionOpenSource,
        workspace_root: WirePath,
        initial: crate::session::WireSessionInitialState,
    },
    CreateSessionInitialized {
        workspace: WireWorkspaceKey,
        initial: crate::session::WireSessionInitialState,
    },
    CreateSessionWithProjectAgent {
        workspace: WireWorkspaceKey,
        agent: String,
    },
    EnsureSessionRuntime {
        session: WireSessionKey,
    },
    DiscoverSessionCommands {
        session: WireSessionKey,
    },
    Prompt {
        session: WireSessionKey,
        text: String,
        mode: WirePromptMode,
    },
    PromptWithImages {
        session: WireSessionKey,
        text: String,
        images: Vec<crate::conversation::WirePromptImage>,
        mode: WirePromptMode,
    },
    Settings {
        session: WireSessionKey,
        intent: crate::session::WireSettingsIntent,
    },
    CompactSession {
        lease: WireRuntimeLease,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        custom_instructions: Option<String>,
    },
    DecidePermission {
        lease: WireRuntimeLease,
        request: String,
        decision: WirePermissionDecision,
    },
    ClearQueue {
        lease: WireRuntimeLease,
    },
    ChangeQueueItem {
        lease: WireRuntimeLease,
        item: WireQueueItemId,
        action: WireQueueItemAction,
    },
    StopWork {
        lease: WireRuntimeLease,
    },
    InspectSubagentObservation {
        lease: WireRuntimeLease,
        request: crate::conversation::subagents::WireObservationInspectRequest,
    },
    RefreshSubagentObservation {
        lease: WireRuntimeLease,
    },
    SteerSubagentObservation {
        lease: WireRuntimeLease,
        request: crate::conversation::subagents::WireObservationSteerRequest,
    },
    CancelSubagentInspection {
        lease: WireRuntimeLease,
        request_id: String,
    },
    ReleaseSession {
        lease: WireRuntimeLease,
    },
    PrepareSessionClose {
        session: WireSessionKey,
    },
    PrepareSessionCloseAt {
        session: WireSessionKey,
        incarnation: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<WireRuntimeLease>,
    },
    PrepareSessionCloseAtBy {
        session: WireSessionKey,
        incarnation: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<WireRuntimeLease>,
        deadline_after_ms: u64,
    },
    CancelSessionClose {
        token: WirePreparationToken,
    },
    CommitSessionClose {
        token: WirePreparationToken,
    },
    RespondToExtension {
        lease: WireRuntimeLease,
        request: String,
        version: u64,
        answer: WireExtensionAnswer,
    },
    PrepareWorkspaceRelease {
        workspace: WireWorkspaceKey,
    },
    PrepareWorkspaceReleaseBy {
        workspace: WireWorkspaceKey,
        deadline_after_ms: u64,
    },
    ApproveWorkspaceRelease {
        token: WirePreparationToken,
        leases: Vec<WireRuntimeLease>,
    },
    CancelWorkspaceRelease {
        token: WirePreparationToken,
    },
    CommitWorkspaceRelease {
        token: WirePreparationToken,
    },
}

impl WireCommand {
    pub fn name(&self) -> &'static str {
        match self {
            Self::OpenSession { .. } => "open_session",
            Self::CreateSession { .. } => "create_session",
            Self::RenameSession { .. } => "rename_session",
            Self::SetSessionTitle { .. } => "set_session_title",
            Self::MarkRead { .. } => "mark_read",
            Self::ArchiveSession { .. } => "archive_session",
            Self::RestoreSession { .. } => "restore_session",
            Self::SaveFile { .. } => "save_file",
            Self::RegisterProject { .. } => "register_project",
            Self::UpdateProject { .. } => "update_project",
            Self::RenameProject { .. } => "rename_project",
            Self::SetProjectAgent { .. } => "set_project_agent",
            Self::RemoveProject { .. } => "remove_project",
            Self::RegisterWorkspace { .. } => "register_workspace",
            Self::UpdateWorkspace { .. } => "update_workspace",
            Self::RenameWorkspace { .. } => "rename_workspace",
            Self::RemoveWorkspace { .. } => "remove_workspace",
            Self::FlushPersistence => "flush_persistence",
            Self::ClaimQueueRecovery { .. } => "claim_queue_recovery",
            Self::AcknowledgeQueueRecovery { .. } => "acknowledge_queue_recovery",
            Self::OpenSessionAt { .. } => "open_session_at",
            Self::OpenSessionInitialized { .. } => "open_session_initialized",
            Self::CreateSessionInitialized { .. } => "create_session_initialized",
            Self::CreateSessionWithProjectAgent { .. } => "create_session_with_project_agent",
            Self::EnsureSessionRuntime { .. } => "ensure_session_runtime",
            Self::DiscoverSessionCommands { .. } => "discover_session_commands",
            Self::Prompt { .. } => "prompt",
            Self::PromptWithImages { .. } => "prompt_with_images",
            Self::Settings { .. } => "settings",
            Self::CompactSession { .. } => "compact_session",
            Self::DecidePermission { .. } => "decide_permission",
            Self::ClearQueue { .. } => "clear_queue",
            Self::ChangeQueueItem { .. } => "change_queue_item",
            Self::StopWork { .. } => "stop_work",
            Self::InspectSubagentObservation { .. } => "inspect_subagent_observation",
            Self::RefreshSubagentObservation { .. } => "refresh_subagent_observation",
            Self::SteerSubagentObservation { .. } => "steer_subagent_observation",
            Self::CancelSubagentInspection { .. } => "cancel_subagent_inspection",
            Self::ReleaseSession { .. } => "release_session",
            Self::PrepareSessionClose { .. } => "prepare_session_close",
            Self::PrepareSessionCloseAt { .. } => "prepare_session_close_at",
            Self::PrepareSessionCloseAtBy { .. } => "prepare_session_close_at_by",
            Self::CancelSessionClose { .. } => "cancel_session_close",
            Self::CommitSessionClose { .. } => "commit_session_close",
            Self::RespondToExtension { .. } => "respond_to_extension",
            Self::PrepareWorkspaceRelease { .. } => "prepare_workspace_release",
            Self::PrepareWorkspaceReleaseBy { .. } => "prepare_workspace_release_by",
            Self::ApproveWorkspaceRelease { .. } => "approve_workspace_release",
            Self::CancelWorkspaceRelease { .. } => "cancel_workspace_release",
            Self::CommitWorkspaceRelease { .. } => "commit_workspace_release",
        }
    }
}

fn project_id(path: &WirePath) -> Result<ProjectId, WireBackendError> {
    ProjectId::from_persisted_path(path.as_path())
        .map_err(|error| WireBackendError::invalid(format!("project root: {error}")))
}

impl TryFrom<WireCommand> for api::Command {
    type Error = WireBackendError;

    fn try_from(value: WireCommand) -> Result<Self, Self::Error> {
        Ok(match value {
            WireCommand::OpenSession { session } => api::Command::OpenSession {
                session: session.to_api()?,
            },
            WireCommand::CreateSession { workspace } => api::Command::CreateSession {
                workspace: workspace.to_api()?,
            },
            WireCommand::RenameSession {
                session,
                name,
                expected_service,
                expected_opening_incarnation,
            } => api::Command::RenameSession {
                session: session.to_api()?,
                name,
                expected_service: expected_service.to_api()?,
                expected_opening_incarnation,
            },
            WireCommand::SetSessionTitle { session, name } => api::Command::SetSessionTitle {
                session: session.to_api()?,
                name,
            },
            WireCommand::MarkRead { service, through } => api::Command::MarkRead {
                service: service.to_api()?,
                through: through.to_api()?,
            },
            WireCommand::ArchiveSession {
                session,
                archived_at,
            } => api::Command::ArchiveSession {
                session: session.to_api()?,
                archived_at,
            },
            WireCommand::RestoreSession { session } => api::Command::RestoreSession {
                session: session.to_api()?,
            },
            WireCommand::SaveFile {
                file,
                generation,
                text,
                line_ending,
                target,
            } => api::Command::SaveFile {
                file: file.to_api()?,
                generation,
                text: Arc::new(text),
                line_ending: line_ending.into(),
                target: target.to_api(),
            },
            WireCommand::RegisterProject {
                root,
                display_name,
                description,
            } => api::Command::RegisterProject {
                root: root.to_path_buf(),
                display_name,
                description,
            },
            WireCommand::UpdateProject { project } => {
                if ProjectId::from_persisted_path(project.id.as_path()).is_err() {
                    return Err(WireBackendError::invalid("project root is not canonical"));
                }
                api::Command::UpdateProject {
                    project: project.to_api()?,
                }
            }
            WireCommand::RenameProject {
                backend,
                project,
                expected_generation,
                expected_revision,
                name,
            } => api::Command::RenameProject {
                backend: backend.to_api()?,
                project: project_id(&project)?,
                expected_generation,
                expected_revision,
                name,
            },
            WireCommand::SetProjectAgent { project, agent } => api::Command::SetProjectAgent {
                project: project_id(&project)?,
                agent,
            },
            WireCommand::RemoveProject { project } => api::Command::RemoveProject {
                project: project_id(&project)?,
            },
            WireCommand::RegisterWorkspace { definition } => api::Command::RegisterWorkspace {
                definition: definition.to_api()?,
            },
            WireCommand::UpdateWorkspace { definition } => api::Command::UpdateWorkspace {
                definition: definition.to_api()?,
            },
            WireCommand::RenameWorkspace {
                workspace,
                expected_revision,
                name,
            } => api::Command::RenameWorkspace {
                workspace: workspace.to_api()?,
                expected_revision,
                name,
            },
            WireCommand::RemoveWorkspace { workspace } => api::Command::RemoveWorkspace {
                workspace: workspace.to_api()?,
            },
            WireCommand::FlushPersistence => api::Command::FlushPersistence,
            WireCommand::ClaimQueueRecovery { key } => api::Command::ClaimQueueRecovery {
                key: key.try_into()?,
            },
            WireCommand::AcknowledgeQueueRecovery { key, claim } => {
                api::Command::AcknowledgeQueueRecovery {
                    key: key.try_into()?,
                    claim: claim.to_api()?,
                }
            }
            WireCommand::OpenSessionAt {
                session,
                source,
                workspace_root,
            } => api::Command::OpenSessionAt {
                session: session.to_api()?,
                source: source.try_into()?,
                workspace_root: workspace_root.as_path().to_path_buf(),
            },
            WireCommand::OpenSessionInitialized {
                session,
                source,
                workspace_root,
                initial,
            } => api::Command::OpenSessionInitialized {
                session: session.to_api()?,
                source: source.try_into()?,
                workspace_root: workspace_root.as_path().to_path_buf(),
                initial: initial.into(),
            },
            WireCommand::CreateSessionInitialized { workspace, initial } => {
                api::Command::CreateSessionInitialized {
                    workspace: workspace.to_api()?,
                    initial: initial.into(),
                }
            }
            WireCommand::CreateSessionWithProjectAgent { workspace, agent } => {
                api::Command::CreateSessionWithProjectAgent {
                    workspace: workspace.to_api()?,
                    agent,
                }
            }
            WireCommand::EnsureSessionRuntime { session } => api::Command::EnsureSessionRuntime {
                session: session.to_api()?,
            },
            WireCommand::DiscoverSessionCommands { session } => {
                api::Command::DiscoverSessionCommands {
                    session: session.to_api()?,
                }
            }
            WireCommand::Prompt {
                session,
                text,
                mode,
            } => api::Command::Prompt {
                session: session.to_api()?,
                text,
                mode: mode.into(),
            },
            WireCommand::PromptWithImages {
                session,
                text,
                images,
                mode,
            } => api::Command::PromptWithImages {
                session: session.to_api()?,
                text,
                images: images.into_iter().map(Into::into).collect(),
                mode: mode.into(),
            },
            WireCommand::Settings { session, intent } => api::Command::Settings {
                session: session.to_api()?,
                intent: intent.try_into()?,
            },
            WireCommand::CompactSession {
                lease,
                custom_instructions,
            } => api::Command::CompactSession {
                lease: lease.to_api()?,
                custom_instructions,
            },
            WireCommand::DecidePermission {
                lease,
                request,
                decision,
            } => api::Command::DecidePermission {
                lease: lease.to_api()?,
                request,
                decision: decision.into(),
            },
            WireCommand::ClearQueue { lease } => api::Command::ClearQueue {
                lease: lease.to_api()?,
            },
            WireCommand::ChangeQueueItem {
                lease,
                item,
                action,
            } => api::Command::ChangeQueueItem {
                lease: lease.to_api()?,
                item: item.try_into()?,
                action: action.into(),
            },
            WireCommand::StopWork { lease } => api::Command::StopWork {
                lease: lease.to_api()?,
            },
            WireCommand::InspectSubagentObservation { lease, request } => {
                api::Command::InspectSubagentObservation {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            WireCommand::RefreshSubagentObservation { lease } => {
                api::Command::RefreshSubagentObservation {
                    lease: lease.to_api()?,
                }
            }
            WireCommand::SteerSubagentObservation { lease, request } => {
                api::Command::SteerSubagentObservation {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            WireCommand::CancelSubagentInspection { lease, request_id } => {
                api::Command::CancelSubagentInspection {
                    lease: lease.to_api()?,
                    request_id,
                }
            }
            WireCommand::ReleaseSession { lease } => api::Command::ReleaseSession {
                lease: lease.to_api()?,
            },
            WireCommand::PrepareSessionClose { session } => api::Command::PrepareSessionClose {
                session: session.to_api()?,
            },
            WireCommand::PrepareSessionCloseAt {
                session,
                incarnation,
                lease,
            } => api::Command::PrepareSessionCloseAt {
                session: session.to_api()?,
                incarnation,
                lease: lease.map(|lease| lease.to_api()).transpose()?,
            },
            WireCommand::PrepareSessionCloseAtBy {
                session,
                incarnation,
                lease,
                deadline_after_ms,
            } => api::Command::PrepareSessionCloseAtBy {
                session: session.to_api()?,
                incarnation,
                lease: lease.map(|lease| lease.to_api()).transpose()?,
                admission_deadline: deadline(deadline_after_ms)?,
            },
            WireCommand::CancelSessionClose { token } => api::Command::CancelSessionClose {
                token: token.to_api()?,
            },
            WireCommand::CommitSessionClose { token } => api::Command::CommitSessionClose {
                token: token.to_api()?,
            },
            WireCommand::RespondToExtension {
                lease,
                request,
                version,
                answer,
            } => api::Command::RespondToExtension {
                lease: lease.to_api()?,
                request,
                version: api::identity::ExtensionRequestVersion::new(
                    std::num::NonZeroU64::new(version)
                        .ok_or_else(|| WireBackendError::invalid("extension version is zero"))?,
                ),
                answer: answer.into(),
            },
            WireCommand::PrepareWorkspaceRelease { workspace } => {
                api::Command::PrepareWorkspaceRelease {
                    workspace: workspace.to_api()?,
                }
            }
            WireCommand::PrepareWorkspaceReleaseBy {
                workspace,
                deadline_after_ms,
            } => api::Command::PrepareWorkspaceReleaseBy {
                workspace: workspace.to_api()?,
                admission_deadline: deadline(deadline_after_ms)?,
            },
            WireCommand::ApproveWorkspaceRelease { token, leases } => {
                api::Command::ApproveWorkspaceRelease {
                    token: token.to_api()?,
                    leases: leases
                        .iter()
                        .map(|lease| lease.to_api())
                        .collect::<Result<_, _>>()?,
                }
            }
            WireCommand::CancelWorkspaceRelease { token } => api::Command::CancelWorkspaceRelease {
                token: token.to_api()?,
            },
            WireCommand::CommitWorkspaceRelease { token } => api::Command::CommitWorkspaceRelease {
                token: token.to_api()?,
            },
        })
    }
}

impl TryFrom<&api::Command> for WireCommand {
    type Error = WireBackendError;

    fn try_from(value: &api::Command) -> Result<Self, Self::Error> {
        Ok(match value {
            api::Command::OpenSession { session } => Self::OpenSession {
                session: WireSessionKey::from(session),
            },
            api::Command::CreateSession { workspace } => Self::CreateSession {
                workspace: WireWorkspaceKey::from(workspace),
            },
            api::Command::RenameSession {
                session,
                name,
                expected_service,
                expected_opening_incarnation,
            } => Self::RenameSession {
                session: WireSessionKey::from(session),
                name: name.clone(),
                expected_service: WireServiceId::from(expected_service),
                expected_opening_incarnation: *expected_opening_incarnation,
            },
            api::Command::SetSessionTitle { session, name } => Self::SetSessionTitle {
                session: WireSessionKey::from(session),
                name: name.clone(),
            },
            api::Command::MarkRead { service, through } => Self::MarkRead {
                service: WireServiceId::from(service),
                through: WireMessageKey::from(through),
            },
            api::Command::ArchiveSession {
                session,
                archived_at,
            } => Self::ArchiveSession {
                session: WireSessionKey::from(session),
                archived_at: *archived_at,
            },
            api::Command::RestoreSession { session } => Self::RestoreSession {
                session: WireSessionKey::from(session),
            },
            api::Command::SaveFile {
                file,
                generation,
                text,
                line_ending,
                target,
            } => Self::SaveFile {
                file: WireFileKey::from(file),
                generation: *generation,
                text: text.as_str().to_owned(),
                line_ending: (*line_ending).into(),
                target: WireSaveTarget::from(target),
            },
            api::Command::RegisterProject {
                root,
                display_name,
                description,
            } => Self::RegisterProject {
                root: WirePath::from_path(root)?,
                display_name: display_name.clone(),
                description: description.clone(),
            },
            api::Command::UpdateProject { project } => Self::UpdateProject {
                project: WireProjectMetadata::from(project),
            },
            api::Command::RenameProject {
                backend,
                project,
                expected_generation,
                expected_revision,
                name,
            } => Self::RenameProject {
                backend: WireBackendId {
                    value: backend.as_str().into(),
                },
                project: WirePath::new(project.as_str()).expect("project ids are non-empty UTF-8"),
                expected_generation: expected_generation.clone(),
                expected_revision: *expected_revision,
                name: name.clone(),
            },
            api::Command::SetProjectAgent { project, agent } => Self::SetProjectAgent {
                project: WirePath::new(project.as_str()).expect("project ids are non-empty UTF-8"),
                agent: agent.clone(),
            },
            api::Command::RemoveProject { project } => Self::RemoveProject {
                project: WirePath::new(project.as_str()).expect("project ids are non-empty UTF-8"),
            },
            api::Command::RegisterWorkspace { definition } => Self::RegisterWorkspace {
                definition: WireWorkspaceDefinition::from(definition),
            },
            api::Command::UpdateWorkspace { definition } => Self::UpdateWorkspace {
                definition: WireWorkspaceDefinition::from(definition),
            },
            api::Command::RenameWorkspace {
                workspace,
                expected_revision,
                name,
            } => Self::RenameWorkspace {
                workspace: WireWorkspaceKey::from(workspace),
                expected_revision: *expected_revision,
                name: name.clone(),
            },
            api::Command::RemoveWorkspace { workspace } => Self::RemoveWorkspace {
                workspace: WireWorkspaceKey::from(workspace),
            },
            api::Command::FlushPersistence => Self::FlushPersistence,
            api::Command::ClaimQueueRecovery { key } => Self::ClaimQueueRecovery {
                key: WireQueueRecoveryKey::try_from(key)?,
            },
            api::Command::AcknowledgeQueueRecovery { key, claim } => {
                Self::AcknowledgeQueueRecovery {
                    key: WireQueueRecoveryKey::try_from(key)?,
                    claim: WireRequestId::from(claim),
                }
            }
            api::Command::OpenSessionAt {
                session,
                source,
                workspace_root,
            } => Self::OpenSessionAt {
                session: WireSessionKey::from(session),
                source: source.try_into()?,
                workspace_root: WirePath::from_path(workspace_root)?,
            },
            api::Command::OpenSessionInitialized {
                session,
                source,
                workspace_root,
                initial,
            } => Self::OpenSessionInitialized {
                session: WireSessionKey::from(session),
                source: source.try_into()?,
                workspace_root: WirePath::from_path(workspace_root)?,
                initial: initial.into(),
            },
            api::Command::CreateSessionInitialized { workspace, initial } => {
                Self::CreateSessionInitialized {
                    workspace: WireWorkspaceKey::from(workspace),
                    initial: initial.into(),
                }
            }
            api::Command::CreateSessionWithProjectAgent { workspace, agent } => {
                Self::CreateSessionWithProjectAgent {
                    workspace: WireWorkspaceKey::from(workspace),
                    agent: agent.clone(),
                }
            }
            api::Command::EnsureSessionRuntime { session } => Self::EnsureSessionRuntime {
                session: WireSessionKey::from(session),
            },
            api::Command::DiscoverSessionCommands { session } => Self::DiscoverSessionCommands {
                session: WireSessionKey::from(session),
            },
            api::Command::Prompt {
                session,
                text,
                mode,
            } => Self::Prompt {
                session: WireSessionKey::from(session),
                text: text.clone(),
                mode: (*mode).into(),
            },
            api::Command::PromptWithImages {
                session,
                text,
                images,
                mode,
            } => Self::PromptWithImages {
                session: WireSessionKey::from(session),
                text: text.clone(),
                images: images.iter().map(Into::into).collect(),
                mode: (*mode).into(),
            },
            api::Command::Settings { session, intent } => Self::Settings {
                session: WireSessionKey::from(session),
                intent: intent.try_into()?,
            },
            api::Command::CompactSession {
                lease,
                custom_instructions,
            } => Self::CompactSession {
                lease: WireRuntimeLease::from(lease),
                custom_instructions: custom_instructions.clone(),
            },
            api::Command::DecidePermission {
                lease,
                request,
                decision,
            } => Self::DecidePermission {
                lease: WireRuntimeLease::from(lease),
                request: request.clone(),
                decision: decision.into(),
            },
            api::Command::ClearQueue { lease } => Self::ClearQueue {
                lease: WireRuntimeLease::from(lease),
            },
            api::Command::ChangeQueueItem {
                lease,
                item,
                action,
            } => Self::ChangeQueueItem {
                lease: WireRuntimeLease::from(lease),
                item: WireQueueItemId::try_from(item)?,
                action: (*action).into(),
            },
            api::Command::StopWork { lease } => Self::StopWork {
                lease: WireRuntimeLease::from(lease),
            },
            api::Command::InspectSubagentObservation { lease, request } => {
                Self::InspectSubagentObservation {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            api::Command::RefreshSubagentObservation { lease } => {
                Self::RefreshSubagentObservation {
                    lease: WireRuntimeLease::from(lease),
                }
            }
            api::Command::SteerSubagentObservation { lease, request } => {
                Self::SteerSubagentObservation {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            api::Command::CancelSubagentInspection { lease, request_id } => {
                Self::CancelSubagentInspection {
                    lease: WireRuntimeLease::from(lease),
                    request_id: request_id.clone(),
                }
            }
            api::Command::ReleaseSession { lease } => Self::ReleaseSession {
                lease: WireRuntimeLease::from(lease),
            },
            api::Command::PrepareSessionClose { session } => Self::PrepareSessionClose {
                session: WireSessionKey::from(session),
            },
            api::Command::PrepareSessionCloseAt {
                session,
                incarnation,
                lease,
            } => Self::PrepareSessionCloseAt {
                session: WireSessionKey::from(session),
                incarnation: *incarnation,
                lease: lease.as_ref().map(WireRuntimeLease::from),
            },
            api::Command::PrepareSessionCloseAtBy {
                session,
                incarnation,
                lease,
                admission_deadline,
            } => Self::PrepareSessionCloseAtBy {
                session: WireSessionKey::from(session),
                incarnation: *incarnation,
                lease: lease.as_ref().map(WireRuntimeLease::from),
                deadline_after_ms: deadline_after_ms(*admission_deadline),
            },
            api::Command::CancelSessionClose { token } => Self::CancelSessionClose {
                token: WirePreparationToken::from(token),
            },
            api::Command::CommitSessionClose { token } => Self::CommitSessionClose {
                token: WirePreparationToken::from(token),
            },
            api::Command::RespondToExtension {
                lease,
                request,
                version,
                answer,
            } => Self::RespondToExtension {
                lease: WireRuntimeLease::from(lease),
                request: request.clone(),
                version: version.get(),
                answer: answer.into(),
            },
            api::Command::PrepareWorkspaceRelease { workspace } => Self::PrepareWorkspaceRelease {
                workspace: WireWorkspaceKey::from(workspace),
            },
            api::Command::PrepareWorkspaceReleaseBy {
                workspace,
                admission_deadline,
            } => Self::PrepareWorkspaceReleaseBy {
                workspace: WireWorkspaceKey::from(workspace),
                deadline_after_ms: deadline_after_ms(*admission_deadline),
            },
            api::Command::ApproveWorkspaceRelease { token, leases } => {
                Self::ApproveWorkspaceRelease {
                    token: WirePreparationToken::from(token),
                    leases: leases.iter().map(WireRuntimeLease::from).collect(),
                }
            }
            api::Command::CancelWorkspaceRelease { token } => Self::CancelWorkspaceRelease {
                token: WirePreparationToken::from(token),
            },
            api::Command::CommitWorkspaceRelease { token } => Self::CommitWorkspaceRelease {
                token: WirePreparationToken::from(token),
            },
        })
    }
}

fn deadline(deadline_after_ms: u64) -> Result<std::time::Instant, WireBackendError> {
    if !(1..=60_000).contains(&deadline_after_ms) {
        return Err(WireBackendError::invalid(
            "deadline_after_ms is outside 1..=60000",
        ));
    }
    Ok(std::time::Instant::now() + std::time::Duration::from_millis(deadline_after_ms))
}

fn deadline_after_ms(deadline: std::time::Instant) -> u64 {
    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
    u64::try_from(remaining.as_millis())
        .unwrap_or(60_000)
        .clamp(1, 60_000)
}

/// Command receipts that are meaningful to a client. `Delivered` answers a
/// command that is still running, so it is not a receipt here.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireCommandResult {
    Applied {
        revision: u64,
    },
    ProjectRenamed {
        backend: WireBackendId,
        project: WirePath,
        generation: String,
        revision: u64,
        name: String,
    },
    WorkspaceRenamed {
        workspace: WireWorkspaceKey,
        name: String,
        naming: WireWorkspaceNaming,
        revision: u64,
    },
    SessionOpened {
        session: WireSessionKey,
    },
    SessionCreated {
        session: WireSessionKey,
    },
    FileSaved {
        file: WireFileKey,
        generation: u64,
        fingerprint: WireFileFingerprint,
    },
    ProjectRegistered {
        project: WireProjectMetadata,
    },
    WorkspaceRegistered {
        workspace: WireWorkspaceKey,
    },
    PersistenceFlushed {
        revision: u64,
    },
    StopAfterQueueReconciliation {
        request: WireRequestId,
        operation: WireRequestId,
        lease: WireRuntimeLease,
        observed: WireQueueRecoveryKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        abort: Option<Result<(), WireBackendError>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<WireBackendError>,
    },
    QueueRecoveryClaimed {
        request: WireRequestId,
        key: WireQueueRecoveryKey,
        claim: WireRequestId,
        payloads: Vec<crate::session::WireQueuePayload>,
    },
    QueueRecoveryAcknowledged {
        request: WireRequestId,
        key: WireQueueRecoveryKey,
        claim: WireRequestId,
    },
    RuntimeAttached {
        lease: WireRuntimeLease,
    },
    SessionCommandsDiscovered {
        lease: WireRuntimeLease,
        commands: Vec<WireSessionCommand>,
    },
    Delivered(WireDeliveryReceipt),
    QueueControlled {
        receipt: crate::session::WireQueueControlReceipt,
    },
    QueueItemChanged(crate::session::WireQueueItemReceipt),
    ObservationInspectionDispatched {
        lease: WireRuntimeLease,
        request: crate::conversation::subagents::WireObservationInspectRequest,
    },
    ChildSteeringDispatched {
        lease: WireRuntimeLease,
        request: crate::conversation::subagents::WireObservationSteerRequest,
    },
    Released {
        lease: WireRuntimeLease,
    },
    Prepared(WireReleasePreparation),
    SessionClosePrepared {
        token: WirePreparationToken,
        session: WireSessionKey,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<WireRuntimeLease>,
    },
}

impl WireCommandResult {
    pub fn to_api(&self) -> Result<api::CommandResult, WireBackendError> {
        Ok(match self {
            Self::Applied { revision } => api::CommandResult::Applied {
                revision: *revision,
            },
            Self::ProjectRenamed {
                backend,
                project,
                generation,
                revision,
                name,
            } => {
                if generation.is_empty()
                    || *revision == 0
                    || name.is_empty()
                    || name.trim() != name
                    || name.len() > 256
                    || name.chars().any(char::is_control)
                {
                    return Err(WireBackendError::invalid("invalid project rename receipt"));
                }
                api::CommandResult::ProjectRenamed {
                    backend: backend.to_api()?,
                    project: project_id(project)?,
                    generation: generation.clone(),
                    revision: *revision,
                    name: name.clone(),
                }
            }
            Self::WorkspaceRenamed {
                workspace,
                name,
                naming,
                revision,
            } => {
                if naming.provenance != crate::workspace::naming::WireWorkspaceNameProvenance::User
                    || !naming.auto_name_settled
                    || naming.revision == 0
                    || naming.revision > *revision
                    || name.is_empty()
                    || name.trim() != name
                    || name.len() > 256
                    || name.chars().any(char::is_control)
                {
                    return Err(WireBackendError::invalid(
                        "invalid workspace rename receipt",
                    ));
                }
                api::CommandResult::WorkspaceRenamed {
                    workspace: workspace.to_api()?,
                    name: name.clone(),
                    naming: naming.to_api()?,
                    revision: *revision,
                }
            }
            Self::SessionOpened { session } => api::CommandResult::SessionOpened(session.to_api()?),
            Self::SessionCreated { session } => {
                api::CommandResult::SessionCreated(session.to_api()?)
            }
            Self::FileSaved {
                file,
                generation,
                fingerprint,
            } => api::CommandResult::FileSaved {
                file: file.to_api()?,
                generation: *generation,
                fingerprint: fingerprint.into(),
            },
            Self::ProjectRegistered { project } => {
                api::CommandResult::ProjectRegistered(project.to_api()?)
            }
            Self::WorkspaceRegistered { workspace } => {
                api::CommandResult::WorkspaceRegistered(workspace.to_api()?)
            }
            Self::PersistenceFlushed { revision } => api::CommandResult::PersistenceFlushed {
                revision: *revision,
            },
            Self::StopAfterQueueReconciliation {
                request,
                operation,
                lease,
                observed,
                abort,
                error,
            } => api::CommandResult::StopAfterQueueReconciliation {
                request: request.to_api()?,
                operation: operation.to_api()?,
                lease: lease.to_api()?,
                observed: observed.clone().try_into()?,
                abort: abort
                    .clone()
                    .map(|result| result.map_err(|error| error.to_api())),
                error: error.as_ref().map(|error| error.to_api()),
            },
            Self::QueueRecoveryClaimed {
                request,
                key,
                claim,
                payloads,
            } => api::CommandResult::QueueRecoveryClaimed {
                request: request.to_api()?,
                key: key.clone().try_into()?,
                claim: claim.to_api()?,
                payloads: payloads.iter().cloned().map(Into::into).collect(),
            },
            Self::QueueRecoveryAcknowledged {
                request,
                key,
                claim,
            } => api::CommandResult::QueueRecoveryAcknowledged {
                request: request.to_api()?,
                key: key.clone().try_into()?,
                claim: claim.to_api()?,
            },
            Self::RuntimeAttached { lease } => api::CommandResult::RuntimeAttached {
                lease: lease.to_api()?,
            },
            Self::SessionCommandsDiscovered { lease, commands } => {
                api::CommandResult::SessionCommandsDiscovered {
                    lease: lease.to_api()?,
                    commands: commands.iter().map(WireSessionCommand::to_api).collect(),
                }
            }
            Self::Delivered(receipt) => api::CommandResult::Delivered(receipt.clone().try_into()?),
            Self::QueueControlled { receipt } => {
                api::CommandResult::QueueControlled(receipt.clone().try_into()?)
            }
            Self::QueueItemChanged(receipt) => {
                api::CommandResult::QueueItemChanged(receipt.clone().try_into()?)
            }
            Self::ObservationInspectionDispatched { lease, request } => {
                api::CommandResult::ObservationInspectionDispatched {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            Self::ChildSteeringDispatched { lease, request } => {
                api::CommandResult::ChildSteeringDispatched {
                    lease: lease.to_api()?,
                    request: request.clone().into(),
                }
            }
            Self::Released { lease } => api::CommandResult::Released {
                lease: lease.to_api()?,
            },
            Self::Prepared(preparation) => api::CommandResult::Prepared(
                api::commands::ReleasePreparation::try_from(preparation.clone())?,
            ),
            Self::SessionClosePrepared {
                token,
                session,
                lease,
            } => api::CommandResult::SessionClosePrepared {
                token: token.to_api()?,
                session: session.to_api()?,
                lease: lease.as_ref().map(|lease| lease.to_api()).transpose()?,
            },
        })
    }
}

impl TryFrom<&api::CommandResult> for WireCommandResult {
    type Error = WireBackendError;

    fn try_from(value: &api::CommandResult) -> Result<Self, Self::Error> {
        Ok(match value {
            api::CommandResult::Applied { revision } => Self::Applied {
                revision: *revision,
            },
            api::CommandResult::ProjectRenamed {
                backend,
                project,
                generation,
                revision,
                name,
            } => Self::ProjectRenamed {
                backend: WireBackendId {
                    value: backend.as_str().into(),
                },
                project: WirePath::new(project.as_str()).expect("project ids are non-empty UTF-8"),
                generation: generation.clone(),
                revision: *revision,
                name: name.clone(),
            },
            api::CommandResult::WorkspaceRenamed {
                workspace,
                name,
                naming,
                revision,
            } => Self::WorkspaceRenamed {
                workspace: WireWorkspaceKey::from(workspace),
                name: name.clone(),
                naming: WireWorkspaceNaming::from(naming),
                revision: *revision,
            },
            api::CommandResult::SessionOpened(session) => Self::SessionOpened {
                session: WireSessionKey::from(session),
            },
            api::CommandResult::SessionCreated(session) => Self::SessionCreated {
                session: WireSessionKey::from(session),
            },
            api::CommandResult::FileSaved {
                file,
                generation,
                fingerprint,
            } => Self::FileSaved {
                file: WireFileKey::from(file),
                generation: *generation,
                fingerprint: WireFileFingerprint::from(fingerprint),
            },
            api::CommandResult::ProjectRegistered(project) => Self::ProjectRegistered {
                project: WireProjectMetadata::from(project),
            },
            api::CommandResult::WorkspaceRegistered(workspace) => Self::WorkspaceRegistered {
                workspace: WireWorkspaceKey::from(workspace),
            },
            api::CommandResult::PersistenceFlushed { revision } => Self::PersistenceFlushed {
                revision: *revision,
            },
            api::CommandResult::StopAfterQueueReconciliation {
                request,
                operation,
                lease,
                observed,
                abort,
                error,
            } => Self::StopAfterQueueReconciliation {
                request: WireRequestId::from(request),
                operation: WireRequestId::from(operation),
                lease: WireRuntimeLease::from(lease),
                observed: WireQueueRecoveryKey::try_from(observed)?,
                abort: abort
                    .as_ref()
                    .map(|result| result.as_ref().map(|_| ()).map_err(WireBackendError::from)),
                error: error.as_ref().map(WireBackendError::from),
            },
            api::CommandResult::QueueRecoveryClaimed {
                request,
                key,
                claim,
                payloads,
            } => Self::QueueRecoveryClaimed {
                request: WireRequestId::from(request),
                key: WireQueueRecoveryKey::try_from(key)?,
                claim: WireRequestId::from(claim),
                payloads: payloads.iter().map(Into::into).collect(),
            },
            api::CommandResult::QueueRecoveryAcknowledged {
                request,
                key,
                claim,
            } => Self::QueueRecoveryAcknowledged {
                request: WireRequestId::from(request),
                key: WireQueueRecoveryKey::try_from(key)?,
                claim: WireRequestId::from(claim),
            },
            api::CommandResult::RuntimeAttached { lease } => Self::RuntimeAttached {
                lease: WireRuntimeLease::from(lease),
            },
            api::CommandResult::SessionCommandsDiscovered { lease, commands } => {
                Self::SessionCommandsDiscovered {
                    lease: WireRuntimeLease::from(lease),
                    commands: commands.iter().map(WireSessionCommand::from).collect(),
                }
            }
            api::CommandResult::Delivered(receipt) => Self::Delivered(receipt.into()),
            api::CommandResult::QueueControlled(receipt) => Self::QueueControlled {
                receipt: receipt.try_into()?,
            },
            api::CommandResult::QueueItemChanged(receipt) => {
                Self::QueueItemChanged(receipt.try_into()?)
            }
            api::CommandResult::ObservationInspectionDispatched { lease, request } => {
                Self::ObservationInspectionDispatched {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            api::CommandResult::ChildSteeringDispatched { lease, request } => {
                Self::ChildSteeringDispatched {
                    lease: WireRuntimeLease::from(lease),
                    request: request.into(),
                }
            }
            api::CommandResult::Released { lease } => Self::Released {
                lease: WireRuntimeLease::from(lease),
            },
            api::CommandResult::Prepared(preparation) => {
                Self::Prepared(WireReleasePreparation::try_from(preparation)?)
            }
            api::CommandResult::SessionClosePrepared {
                token,
                session,
                lease,
            } => Self::SessionClosePrepared {
                token: WirePreparationToken::from(token),
                session: WireSessionKey::from(session),
                lease: lease.as_ref().map(WireRuntimeLease::from),
            },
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

/// Capabilities the daemon actually serves.
///
/// The booleans are conservative and copied from the served backend. Session,
/// settings, extension, file and registry areas are advertised only when the
/// backend reports them; `queries`/`commands` name the full closed catalog this
/// build can dispatch.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireCapabilities {
    pub backend: crate::ids::WireBackendId,
    #[serde(with = "crate::ids::u128_text")]
    pub epoch: u128,
    /// Lowest payload schema this host can decode.
    pub wire_schema_min: u32,
    /// Highest payload schema this host can decode.
    pub wire_schema_max: u32,
    /// Non-operation capabilities such as `git`, `pty` or `file.watch`.
    pub features: Vec<String>,
    pub sessions: bool,
    pub settings: bool,
    pub extensions: bool,
    pub files: bool,
    pub file_save: bool,
    pub workspace_registry: bool,
    pub request_capacity: u64,
    pub subscription_capacity: u64,
    pub lifetime: WireLifetimePolicy,
    pub queries: Vec<String>,
    pub commands: Vec<String>,
    pub streaming: bool,
}

/// Duration policy of the served backend, in milliseconds.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireLifetimePolicy {
    pub idle_grace_ms: u64,
    pub stop_timeout_ms: u64,
    pub settings_deadline_ms: u64,
    pub persistence_coalescing_ms: u64,
    pub finalization_deadline_ms: u64,
}

impl WireCapabilities {
    /// Build the honest description of what this daemon process serves.
    pub fn served(
        backend: crate::ids::WireBackendId,
        epoch: u128,
        capabilities: &api::Capabilities,
    ) -> Self {
        let millis =
            |value: std::time::Duration| u64::try_from(value.as_millis()).unwrap_or(u64::MAX);
        Self {
            backend,
            epoch,
            wire_schema_min: crate::MIN_WIRE_SCHEMA_VERSION,
            wire_schema_max: crate::WIRE_SCHEMA_VERSION,
            features: Vec::new(),
            sessions: capabilities.sessions,
            settings: capabilities.settings,
            extensions: capabilities.extensions,
            files: capabilities.files,
            file_save: capabilities.file_save,
            workspace_registry: capabilities.workspace_registry,
            request_capacity: capabilities.request_capacity.get() as u64,
            subscription_capacity: capabilities.subscription_capacity.get() as u64,
            lifetime: WireLifetimePolicy {
                idle_grace_ms: millis(capabilities.lifetime.idle_grace),
                stop_timeout_ms: millis(capabilities.lifetime.stop_timeout),
                settings_deadline_ms: millis(capabilities.lifetime.settings_deadline),
                persistence_coalescing_ms: millis(capabilities.lifetime.persistence_coalescing),
                finalization_deadline_ms: millis(capabilities.lifetime.finalization_deadline),
            },
            queries: QUERY_CATALOG
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            commands: COMMAND_CATALOG
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            streaming: true,
        }
    }

    /// The product capability shape the served daemon reports.
    pub fn api_capabilities(&self) -> api::Capabilities {
        let nonzero = |value: u64| {
            std::num::NonZeroUsize::new(usize::try_from(value).unwrap_or(1))
                .unwrap_or(std::num::NonZeroUsize::MIN)
        };
        let millis = std::time::Duration::from_millis;
        api::Capabilities {
            sessions: self.sessions,
            settings: self.settings,
            extensions: self.extensions,
            files: self.files,
            file_save: self.file_save,
            workspace_registry: self.workspace_registry,
            request_capacity: nonzero(self.request_capacity),
            subscription_capacity: nonzero(self.subscription_capacity),
            lifetime: api::LocalLifetimePolicy {
                idle_grace: millis(self.lifetime.idle_grace_ms),
                stop_timeout: millis(self.lifetime.stop_timeout_ms),
                settings_deadline: millis(self.lifetime.settings_deadline_ms),
                persistence_coalescing: millis(self.lifetime.persistence_coalescing_ms),
                finalization_deadline: millis(self.lifetime.finalization_deadline_ms),
            },
        }
    }

    pub fn catalog() -> Self {
        Self::served(
            crate::ids::WireBackendId {
                value: "catalog".to_owned(),
            },
            0,
            &api::Capabilities {
                sessions: true,
                settings: true,
                extensions: true,
                files: true,
                file_save: true,
                workspace_registry: true,
                request_capacity: std::num::NonZeroUsize::new(64).expect("non-zero"),
                subscription_capacity: std::num::NonZeroUsize::new(64).expect("non-zero"),
                lifetime: api::LocalLifetimePolicy::desktop(),
            },
        )
    }
}

/// Served identity and capabilities, returned by [`OPERATION_BOOTSTRAP`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WireBootstrap {
    pub schema: u32,
    pub service: crate::ids::WireServiceId,
    pub capabilities: WireCapabilities,
}

impl WireBootstrap {
    /// Refuse a daemon that speaks a schema this client cannot interpret.
    pub fn check_schema(&self) -> Result<(), WireBackendError> {
        check(self.schema)
    }
}

/// Every query name this build serves, in catalog order.
pub const QUERY_CATALOG: &[&str] = &[
    "terminal_agents",
    "registry",
    "agents",
    "project_agent_settings",
    "session_command_catalog",
    "session_commands",
    "discover_sessions",
    "session",
    "history",
    "session_history_page",
    "preview_session_history",
    "settings",
    "resolve_file",
    "list_directory",
    "preview_file",
    "load_file",
    "stat_file",
    "validate_workspace_release",
    "workspace_release_progress",
    "request_outcome",
];

/// Every command name this build serves, in catalog order.
pub const COMMAND_CATALOG: &[&str] = &[
    "acknowledge_queue_recovery",
    "claim_queue_recovery",
    "open_session",
    "open_session_at",
    "open_session_initialized",
    "create_session",
    "create_session_initialized",
    "create_session_with_project_agent",
    "ensure_session_runtime",
    "discover_session_commands",
    "prompt",
    "prompt_with_images",
    "rename_session",
    "set_session_title",
    "mark_read",
    "settings",
    "compact_session",
    "decide_permission",
    "clear_queue",
    "change_queue_item",
    "stop_work",
    "inspect_subagent_observation",
    "refresh_subagent_observation",
    "steer_subagent_observation",
    "cancel_subagent_inspection",
    "release_session",
    "prepare_session_close",
    "prepare_session_close_at",
    "prepare_session_close_at_by",
    "cancel_session_close",
    "commit_session_close",
    "respond_to_extension",
    "archive_session",
    "restore_session",
    "save_file",
    "register_project",
    "update_project",
    "rename_project",
    "set_project_agent",
    "remove_project",
    "register_workspace",
    "update_workspace",
    "rename_workspace",
    "remove_workspace",
    "prepare_workspace_release",
    "prepare_workspace_release_by",
    "approve_workspace_release",
    "cancel_workspace_release",
    "commit_workspace_release",
    "flush_persistence",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::WireErrorCode;

    fn sample_project() -> WireProjectMetadata {
        WireProjectMetadata {
            id: WirePath::new("/tmp/project").expect("literal path"),
            display_name: "Project".to_owned(),
            description: None,
        }
    }

    #[test]
    fn every_query_name_is_reported_once() {
        let mut names: Vec<_> = QUERY_CATALOG.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), QUERY_CATALOG.len());
    }

    #[test]
    fn command_envelope_retains_the_exact_permission_grant() {
        let mut request = WireCommandRequest::new(
            WireWorkspaceKey {
                backend: "backend".into(),
                workspace: "workspace".into(),
            },
            WireCommand::FlushPersistence,
        );
        let legacy = serde_json::to_value(&request).unwrap();
        assert!(legacy.get("permission_grant").is_none());
        assert_eq!(
            serde_json::from_value::<WireCommandRequest>(legacy)
                .unwrap()
                .permission_grant,
            None
        );
        request.permission_grant = Some(73);
        let encoded = serde_json::to_value(&request).unwrap();
        assert_eq!(encoded["permission_grant"], 73);
        assert_eq!(
            serde_json::from_value::<WireCommandRequest>(encoded)
                .unwrap()
                .permission_grant,
            Some(73)
        );
    }

    #[test]
    fn every_command_name_is_reported_once() {
        let mut names: Vec<_> = COMMAND_CATALOG.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), COMMAND_CATALOG.len());
    }

    #[test]
    fn command_names_match_reported_catalog() {
        let commands = [
            WireCommand::OpenSession {
                session: WireSessionKey {
                    workspace: WireWorkspaceKey {
                        backend: "backend".into(),
                        workspace: "workspace".into(),
                    },
                    session: "session".into(),
                },
            },
            WireCommand::FlushPersistence,
        ];
        for command in commands {
            assert!(COMMAND_CATALOG.contains(&command.name()));
        }
    }

    #[test]
    fn project_round_trip_keeps_root_and_display_name() {
        let project = WireProjectMetadata::from(&ProjectMetadata {
            id: ProjectId::from_persisted_path(std::path::Path::new("/tmp/project")).unwrap(),
            display_name: "Project".into(),
            description: Some("description".into()),
        });
        assert_eq!(project, sample_project_with_description());
        assert_eq!(
            project.to_api().expect("both halves parse").display_name,
            "Project"
        );
    }

    fn sample_project_with_description() -> WireProjectMetadata {
        WireProjectMetadata {
            description: Some("description".into()),
            ..sample_project()
        }
    }

    #[test]
    fn invalid_workspace_id_is_refused_before_the_backend() {
        let definition = WireWorkspaceDefinition {
            id: "has space".into(),
            project: WirePath::new("/tmp/project").expect("literal path"),
            checkout: None,
            name: "workspace".into(),
            sessions: Vec::new(),
        };
        let command = WireCommand::RegisterWorkspace { definition };
        let error = api::Command::try_from(command).unwrap_err();
        assert_eq!(error.code, WireErrorCode::InvalidInput);
    }

    #[test]
    fn adversarial_values_and_cross_catalog_results_are_refused() {
        assert!(WirePath::new("").is_err());
        assert!(WirePath::new("bad\npath").is_err());
        assert!(serde_json::from_str::<WirePath>("\"\"").is_err());
        assert!(serde_json::from_str::<WirePath>("\"bad\\npath\"").is_err());
        assert!(serde_json::from_str::<WireWorkspaceFileId>("\"\"").is_err());
        assert!(serde_json::from_str::<WireWorkspaceFileId>("\"bad\\nfile\"").is_err());

        let unknown_query = serde_json::json!({"kind": "not_a_query"});
        assert!(serde_json::from_value::<WireQuery>(unknown_query).is_err());
        let unknown_command = serde_json::json!({"kind": "not_a_command"});
        assert!(serde_json::from_value::<WireCommand>(unknown_command).is_err());

        let mut mismatched_query_result =
            serde_json::to_value(WireQueryResult::Agents(Vec::new())).expect("a query result");
        mismatched_query_result["kind"] = serde_json::json!("registry");
        assert!(serde_json::from_value::<WireQueryResult>(mismatched_query_result).is_err());

        let command_result =
            serde_json::to_value(WireCommandResult::PersistenceFlushed { revision: 3 })
                .expect("a command result");
        assert!(serde_json::from_value::<WireQueryResult>(command_result).is_err());
    }

    fn sample_workspace() -> api::WorkspaceKey {
        api::WorkspaceKey {
            backend: api::BackendId::parse("backend").expect("a literal backend"),
            workspace: WorkspaceId::parse("workspace").expect("a literal workspace"),
        }
    }

    fn sample_session() -> api::SessionKey {
        api::SessionKey {
            workspace: sample_workspace(),
            session: SessionId::new("session"),
        }
    }

    fn sample_service() -> api::ServiceId {
        api::identity::allocate_service_id(
            api::BackendId::parse("backend").expect("a literal backend"),
        )
        .expect("a fresh service id")
    }

    fn sample_file() -> api::FileKey {
        api::FileKey {
            workspace: sample_workspace(),
            file: octarium_domain::workspace::WorkspaceFileId::new("notes.txt")
                .expect("a literal relative path"),
        }
    }

    fn sample_token() -> api::identity::PreparationToken {
        api::identity::PreparationToken {
            service: sample_service(),
            sequence: 7,
            revision: 3,
        }
    }

    /// Every actual `Query` variant converts through the wire catalog. The
    /// production `TryFrom` has no fallback arm, so adding a variant without a
    /// wire representation fails compilation; this test also proves each
    /// supplied input is accepted and advertised under its own name.
    #[test]
    fn every_query_variant_converts_and_is_advertised() {
        let session = sample_session();
        let workspace = sample_workspace();
        let file = sample_file();
        let token = sample_token();
        let queries = [
            Query::SessionHistoryPage {
                session: session.clone(),
                before: Some("opaque-token".into()),
                anchor: None,
                strict_anchor: false,
            },
            Query::TerminalAgents {
                workspace: workspace.clone(),
            },
            Query::Registry,
            Query::Agents,
            Query::ProjectAgentSettings {
                project: ProjectId::from_persisted_path(std::path::Path::new("/tmp/project"))
                    .expect("a literal project path"),
                agent: Some("fixture".into()),
            },
            Query::SessionCommandCatalog {
                session: session.clone(),
            },
            Query::SessionCommands {
                session: session.clone(),
            },
            Query::DiscoverSessions {
                workspace: workspace.clone(),
            },
            Query::Session {
                session: session.clone(),
            },
            Query::History {
                session: session.clone(),
                since: Some("entry-1".into()),
            },
            Query::PreviewSessionHistory {
                session: session.clone(),
                source: std::path::PathBuf::from("/tmp/history.jsonl"),
            },
            Query::Settings {
                session: session.clone(),
            },
            Query::ResolveFile {
                workspace: workspace.clone(),
                path: octarium_domain::workspace::WorkspaceFileId::new("notes.txt")
                    .expect("a literal relative path"),
            },
            Query::ListDirectory {
                workspace: workspace.clone(),
                path: None,
            },
            Query::PreviewFile { file: file.clone() },
            Query::LoadFile {
                file: file.clone(),
                generation: 1,
            },
            Query::StatFile {
                file: file.clone(),
                generation: 1,
            },
            Query::ValidateWorkspaceRelease {
                token: token.clone(),
            },
            Query::WorkspaceReleaseProgress { token },
            Query::RequestOutcome {
                request: api::RequestId {
                    service: sample_service(),
                    sequence: 9,
                },
            },
        ];
        for query in queries {
            let wire = WireQuery::try_from(&query)
                .unwrap_or_else(|error| panic!("{query:?} did not convert: {error:?}"));
            let round_trip = Query::try_from(wire.clone())
                .unwrap_or_else(|error| panic!("{wire:?} did not round-trip: {error:?}"));
            assert_eq!(
                std::mem::discriminant(&round_trip),
                std::mem::discriminant(&query)
            );
        }
    }

    #[test]
    fn invalid_query_and_command_inputs_are_refused_before_the_backend() {
        let session = sample_session();
        let runtime = api::identity::RuntimeLease {
            service: sample_service(),
            session: session.clone(),
            generation: 1,
        };

        let outside_window = WireCommand::PrepareSessionCloseAtBy {
            session: WireSessionKey::from(&session),
            incarnation: 1,
            lease: Some(octarium_wire_runtime_lease(&runtime)),
            deadline_after_ms: 60_001,
        };
        let error = api::Command::try_from(outside_window).unwrap_err();
        assert_eq!(error.code, WireErrorCode::InvalidInput);

        let zero_version = WireCommand::RespondToExtension {
            lease: octarium_wire_runtime_lease(&runtime),
            request: "extension".into(),
            version: 0,
            answer: crate::session::WireExtensionAnswer::Cancel,
        };
        let error = api::Command::try_from(zero_version).unwrap_err();
        assert_eq!(error.code, WireErrorCode::InvalidInput);
    }

    fn wire_workspace() -> WireWorkspaceKey {
        WireWorkspaceKey::from(&sample_workspace())
    }

    fn wire_session() -> WireSessionKey {
        WireSessionKey::from(&sample_session())
    }

    fn wire_service() -> crate::ids::WireServiceId {
        crate::ids::WireServiceId::from(&sample_service())
    }

    fn wire_request(sequence: u64) -> crate::ids::WireRequestId {
        crate::ids::WireRequestId {
            service: wire_service(),
            sequence,
        }
    }

    fn wire_lease() -> crate::lifecycle::WireRuntimeLease {
        crate::lifecycle::WireRuntimeLease {
            service: wire_service(),
            session: wire_session(),
            generation: 1,
        }
    }

    fn wire_token() -> crate::ids::WirePreparationToken {
        crate::ids::WirePreparationToken {
            service: wire_service(),
            sequence: 7,
            revision: 3,
        }
    }

    fn wire_definition() -> WireWorkspaceDefinition {
        WireWorkspaceDefinition {
            id: "workspace".into(),
            project: WirePath::new("/tmp/project").expect("literal project path"),
            checkout: None,
            name: "Fixture workspace".into(),
            sessions: vec!["session".into()],
        }
    }

    fn wire_initial() -> crate::session::WireSessionInitialState {
        crate::session::WireSessionInitialState {
            agent: Some("fixture-agent".into()),
            name: Some("Fixture session".into()),
            model: Some(crate::session::WireInitialModel {
                identity: crate::lifecycle::WireModelChoice {
                    provider: "openai".into(),
                    id: "gpt-fixture".into(),
                },
                name: "GPT Fixture".into(),
                reasoning: true,
            }),
            thinking: Some(crate::lifecycle::WireThinkingChoice("high".into())),
        }
    }

    fn wire_image() -> crate::conversation::WirePromptImage {
        crate::conversation::WirePromptImage {
            mime_type: "image/png".into(),
            data: "aGVsbG8=".into(),
            display_name: Some("fixture.png".into()),
        }
    }

    fn wire_fingerprint() -> crate::files::WireFileFingerprint {
        crate::files::WireFileFingerprint {
            size: 12,
            modified_nanos: Some(42),
            identity: Some((7, 9)),
            content_digest: [7; 32],
        }
    }

    /// One nonempty fixture per wire command. The complete set must cover the
    /// advertised catalog; a new command without a fixture fails this test.
    fn deep_wire_commands() -> Vec<WireCommand> {
        let session = wire_session();
        let workspace = wire_workspace();
        let lease = wire_lease();
        let image = wire_image();
        let open_source = crate::session::WireSessionOpenSource::SavedFile(
            WirePath::new("/tmp/history.jsonl").expect("literal history path"),
        );
        let fence = crate::session::WireSessionSettingsFence {
            lease: lease.clone(),
            revision: 4,
        };
        vec![
            WireCommand::OpenSession {
                session: session.clone(),
            },
            WireCommand::CreateSession {
                workspace: workspace.clone(),
            },
            WireCommand::RenameSession {
                session: session.clone(),
                name: "Renamed session".into(),
                expected_service: wire_service(),
                expected_opening_incarnation: 7,
            },
            WireCommand::SetSessionTitle {
                session: session.clone(),
                name: Some("Titled session".into()),
            },
            WireCommand::MarkRead {
                service: wire_service(),
                through: crate::session::WireMessageKey {
                    session: session.clone(),
                    source_epoch: 3,
                    native_session: "native-1".into(),
                    entry_id: "entry-1".into(),
                },
            },
            WireCommand::ArchiveSession {
                session: session.clone(),
                archived_at: 1_700_000_000,
            },
            WireCommand::RestoreSession {
                session: session.clone(),
            },
            WireCommand::SaveFile {
                file: crate::ids::WireFileKey::from(&sample_file()),
                generation: 4,
                text: "fixture text".into(),
                line_ending: crate::files::WireLineEnding::Lf,
                target: crate::files::WireSaveTarget::Existing {
                    expected: wire_fingerprint(),
                },
            },
            WireCommand::RegisterProject {
                root: WirePath::new("/tmp/project").expect("literal project path"),
                display_name: "Project".into(),
                description: Some("Fixture project".into()),
            },
            WireCommand::UpdateProject {
                project: WireProjectMetadata {
                    id: WirePath::new("/tmp/project").expect("literal project path"),
                    display_name: "Updated project".into(),
                    description: Some("Fixture project".into()),
                },
            },
            WireCommand::RenameProject {
                backend: WireBackendId {
                    value: workspace.backend.clone(),
                },
                project: WirePath::new("/tmp/project").expect("literal project path"),
                expected_generation: "fixture-generation".into(),
                expected_revision: 3,
                name: "Renamed project".into(),
            },
            WireCommand::SetProjectAgent {
                project: WirePath::new("/tmp/project").expect("literal project path"),
                agent: "fixture-agent".into(),
            },
            WireCommand::RemoveProject {
                project: WirePath::new("/tmp/project").expect("literal project path"),
            },
            WireCommand::RegisterWorkspace {
                definition: wire_definition(),
            },
            WireCommand::UpdateWorkspace {
                definition: wire_definition(),
            },
            WireCommand::RenameWorkspace {
                workspace: workspace.clone(),
                expected_revision: 3,
                name: "Renamed".into(),
            },
            WireCommand::RemoveWorkspace {
                workspace: workspace.clone(),
            },
            WireCommand::FlushPersistence,
            WireCommand::ClaimQueueRecovery {
                key: crate::session::WireQueueRecoveryKey {
                    operation: wire_request(3),
                    lease: lease.clone(),
                },
            },
            WireCommand::AcknowledgeQueueRecovery {
                key: crate::session::WireQueueRecoveryKey {
                    operation: wire_request(3),
                    lease: lease.clone(),
                },
                claim: wire_request(4),
            },
            WireCommand::OpenSessionAt {
                session: session.clone(),
                source: open_source.clone(),
                workspace_root: WirePath::new("/tmp/workspace").expect("literal root"),
            },
            WireCommand::OpenSessionInitialized {
                session: session.clone(),
                source: open_source,
                workspace_root: WirePath::new("/tmp/workspace").expect("literal root"),
                initial: wire_initial(),
            },
            WireCommand::CreateSessionInitialized {
                workspace: workspace.clone(),
                initial: wire_initial(),
            },
            WireCommand::CreateSessionWithProjectAgent {
                workspace: workspace.clone(),
                agent: "chosen-agent".into(),
            },
            WireCommand::EnsureSessionRuntime {
                session: session.clone(),
            },
            WireCommand::DiscoverSessionCommands {
                session: session.clone(),
            },
            WireCommand::Prompt {
                session: session.clone(),
                text: "Hello".into(),
                mode: crate::session::WirePromptMode::Prompt,
            },
            WireCommand::PromptWithImages {
                session: session.clone(),
                text: "Look".into(),
                images: vec![image.clone()],
                mode: crate::session::WirePromptMode::Steer,
            },
            WireCommand::Settings {
                session: session.clone(),
                intent: crate::session::WireSettingsIntent::Fenced {
                    fence,
                    change: crate::session::WireSettingsChange::Option(
                        crate::session::WireSessionOptionChange {
                            id: "theme".into(),
                            value: "dark".into(),
                        },
                    ),
                },
            },
            WireCommand::CompactSession {
                lease: lease.clone(),
                custom_instructions: Some("Keep decisions".into()),
            },
            WireCommand::DecidePermission {
                lease: lease.clone(),
                request: "permission-1".into(),
                decision: crate::session::WirePermissionDecision::Select(
                    crate::session::WireSelection("allow".into()),
                ),
            },
            WireCommand::ClearQueue {
                lease: lease.clone(),
            },
            WireCommand::ChangeQueueItem {
                lease: lease.clone(),
                item: crate::session::WireQueueItemId {
                    lease: lease.clone(),
                    sequence: 2,
                },
                action: crate::session::WireQueueItemAction::Resume,
            },
            WireCommand::StopWork {
                lease: lease.clone(),
            },
            WireCommand::InspectSubagentObservation {
                lease: lease.clone(),
                request: crate::conversation::subagents::WireObservationInspectRequest {
                    request_id: "inspect-1".into(),
                    target: crate::conversation::subagents::WireObservationTarget {
                        identity: crate::conversation::subagents::WireObservationIdentity {
                            owner_session_uuid: "owner-1".into(),
                            provider_id: "provider-1".into(),
                            run_id: "run-1".into(),
                            node_id: "node-1".into(),
                        },
                        epoch: "epoch-1".into(),
                    },
                    limit: 25,
                },
            },
            WireCommand::RefreshSubagentObservation {
                lease: lease.clone(),
            },
            WireCommand::SteerSubagentObservation {
                lease: lease.clone(),
                request: crate::conversation::subagents::WireObservationSteerRequest {
                    request_id: "steer-1".into(),
                    target: crate::conversation::subagents::WireObservationTarget {
                        identity: crate::conversation::subagents::WireObservationIdentity {
                            owner_session_uuid: "owner-1".into(),
                            provider_id: "provider-1".into(),
                            run_id: "run-1".into(),
                            node_id: "node-1".into(),
                        },
                        epoch: "epoch-1".into(),
                    },
                    message: "Focus on tests".into(),
                    receipt_only: false,
                },
            },
            WireCommand::CancelSubagentInspection {
                lease: lease.clone(),
                request_id: "inspect-1".into(),
            },
            WireCommand::ReleaseSession {
                lease: lease.clone(),
            },
            WireCommand::PrepareSessionClose {
                session: session.clone(),
            },
            WireCommand::PrepareSessionCloseAt {
                session: session.clone(),
                incarnation: 2,
                lease: Some(lease.clone()),
            },
            WireCommand::PrepareSessionCloseAtBy {
                session: session.clone(),
                incarnation: 2,
                lease: Some(lease.clone()),
                deadline_after_ms: 1_000,
            },
            WireCommand::CancelSessionClose {
                token: wire_token(),
            },
            WireCommand::CommitSessionClose {
                token: wire_token(),
            },
            WireCommand::RespondToExtension {
                lease: lease.clone(),
                request: "extension-1".into(),
                version: 1,
                answer: crate::session::WireExtensionAnswer::Text("yes".into()),
            },
            WireCommand::PrepareWorkspaceRelease {
                workspace: workspace.clone(),
            },
            WireCommand::PrepareWorkspaceReleaseBy {
                workspace: workspace.clone(),
                deadline_after_ms: 1_000,
            },
            WireCommand::ApproveWorkspaceRelease {
                token: wire_token(),
                leases: vec![lease.clone()],
            },
            WireCommand::CancelWorkspaceRelease {
                token: wire_token(),
            },
            WireCommand::CommitWorkspaceRelease {
                token: wire_token(),
            },
        ]
    }

    #[test]
    fn every_command_has_a_deep_nonempty_fixture_and_roundtrips() {
        let commands = deep_wire_commands();
        assert_eq!(commands.len(), COMMAND_CATALOG.len());
        let mut names: Vec<_> = commands.iter().map(WireCommand::name).collect();
        names.sort_unstable();
        let mut advertised: Vec<_> = COMMAND_CATALOG.to_vec();
        advertised.sort_unstable();
        assert_eq!(names, advertised);
        for command in commands {
            let json = serde_json::to_value(&command).expect("serializing a command fixture");
            assert!(
                json.as_object().is_some_and(|object| !object.is_empty()),
                "command fixture is empty: {command:?}"
            );
            let decoded: WireCommand =
                serde_json::from_value(json).expect("decoding a command fixture");
            assert_eq!(decoded, command);
            api::Command::try_from(command).expect("deep command fixture must convert");
        }
    }

    #[test]
    fn strict_history_anchor_is_opt_in_on_the_wire() {
        let encode = |strict_anchor| {
            let request = Query::SessionHistoryPage {
                session: sample_session(),
                before: None,
                anchor: Some("anchor".into()),
                strict_anchor,
            };
            serde_json::to_value(WireQuery::try_from(&request).unwrap()).unwrap()
        };
        for strict_anchor in [false, true] {
            let json = encode(strict_anchor);
            assert_eq!(
                json.get("strict_anchor").and_then(|value| value.as_bool()),
                strict_anchor.then_some(true)
            );
            let wire: WireQuery = serde_json::from_value(json).unwrap();
            assert!(
                matches!(Query::try_from(wire).unwrap(), Query::SessionHistoryPage { strict_anchor: decoded, .. } if decoded == strict_anchor)
            );
        }
    }

    #[test]
    fn every_query_has_a_nonempty_fixture_and_roundtrips() {
        let session = sample_session();
        let workspace = sample_workspace();
        let file = sample_file();
        let token = sample_token();
        let queries = [
            Query::SessionHistoryPage {
                session: session.clone(),
                before: Some("opaque-token".into()),
                anchor: None,
                strict_anchor: false,
            },
            Query::TerminalAgents {
                workspace: workspace.clone(),
            },
            Query::Registry,
            Query::Agents,
            Query::ProjectAgentSettings {
                project: ProjectId::from_persisted_path(std::path::Path::new("/tmp/project"))
                    .expect("a literal project path"),
                agent: Some("fixture".into()),
            },
            Query::SessionCommandCatalog {
                session: session.clone(),
            },
            Query::SessionCommands {
                session: session.clone(),
            },
            Query::DiscoverSessions {
                workspace: workspace.clone(),
            },
            Query::Session {
                session: session.clone(),
            },
            Query::History {
                session: session.clone(),
                since: Some("entry-1".into()),
            },
            Query::PreviewSessionHistory {
                session: session.clone(),
                source: std::path::PathBuf::from("/tmp/history.jsonl"),
            },
            Query::Settings {
                session: session.clone(),
            },
            Query::ResolveFile {
                workspace: workspace.clone(),
                path: octarium_domain::workspace::WorkspaceFileId::new("notes.txt")
                    .expect("a literal relative path"),
            },
            Query::ListDirectory {
                workspace: workspace.clone(),
                path: None,
            },
            Query::PreviewFile { file: file.clone() },
            Query::LoadFile {
                file: file.clone(),
                generation: 1,
            },
            Query::StatFile {
                file: file.clone(),
                generation: 1,
            },
            Query::ValidateWorkspaceRelease {
                token: token.clone(),
            },
            Query::WorkspaceReleaseProgress { token },
            Query::RequestOutcome {
                request: api::RequestId {
                    service: sample_service(),
                    sequence: 9,
                },
            },
        ];
        assert_eq!(queries.len(), QUERY_CATALOG.len());
        for query in queries {
            let wire = WireQuery::try_from(&query)
                .unwrap_or_else(|error| panic!("{query:?} did not convert: {error:?}"));
            let json = serde_json::to_value(&wire).expect("serializing a query fixture");
            assert!(
                json.as_object().is_some_and(|object| !object.is_empty()),
                "query fixture is empty: {wire:?}"
            );
            let decoded: WireQuery =
                serde_json::from_value(json).expect("decoding a query fixture");
            assert_eq!(decoded, wire);
            let round_trip = Query::try_from(decoded)
                .unwrap_or_else(|error| panic!("{wire:?} did not round-trip: {error:?}"));
            assert_eq!(
                std::mem::discriminant(&round_trip),
                std::mem::discriminant(&query)
            );
        }
    }

    fn deep_wire_results() -> Vec<WireCommandResult> {
        let session = wire_session();
        let lease = wire_lease();
        let request = wire_request(5);
        let key = crate::session::WireQueueRecoveryKey {
            operation: wire_request(6),
            lease: lease.clone(),
        };
        let payload = crate::session::WireQueuePayload {
            text: "Queued prompt".into(),
            images: vec![wire_image()],
            mode: crate::session::WirePromptMode::FollowUp,
        };
        let registry = crate::registry::WireCapturedRegistryAuthority {
            backend_id: crate::ids::WireBackendId {
                value: "backend".into(),
            },
            generation: "generation-1".into(),
            revision: 9,
            session_epochs: std::collections::HashMap::from([("session".into(), 2)]),
            projects: std::collections::HashMap::from([(
                "/tmp/project".into(),
                WireProjectMetadata {
                    id: WirePath::new("/tmp/project").expect("literal project path"),
                    display_name: "Project".into(),
                    description: Some("Fixture project".into()),
                },
            )]),
            workspaces: std::collections::HashMap::from([("workspace".into(), wire_definition())]),
        };
        vec![
            WireCommandResult::Applied { revision: 9 },
            WireCommandResult::WorkspaceRenamed {
                workspace: wire_workspace(),
                name: "Renamed".into(),
                revision: 9,
                naming: WireWorkspaceNaming {
                    provenance: crate::workspace::naming::WireWorkspaceNameProvenance::User,
                    revision: 4,
                    auto_name_settled: true,
                },
            },
            WireCommandResult::SessionOpened {
                session: session.clone(),
            },
            WireCommandResult::SessionCreated {
                session: session.clone(),
            },
            WireCommandResult::FileSaved {
                file: crate::ids::WireFileKey::from(&sample_file()),
                generation: 4,
                fingerprint: wire_fingerprint(),
            },
            WireCommandResult::ProjectRegistered {
                project: WireProjectMetadata {
                    id: WirePath::new("/tmp/project").expect("literal project path"),
                    display_name: "Project".into(),
                    description: Some("Fixture project".into()),
                },
            },
            WireCommandResult::WorkspaceRegistered {
                workspace: wire_workspace(),
            },
            WireCommandResult::PersistenceFlushed { revision: 9 },
            WireCommandResult::StopAfterQueueReconciliation {
                request: request.clone(),
                operation: wire_request(7),
                lease: lease.clone(),
                observed: key.clone(),
                abort: Some(Ok(())),
                error: Some(WireBackendError::invalid("fixture refusal")),
            },
            WireCommandResult::QueueRecoveryClaimed {
                request: request.clone(),
                key: key.clone(),
                claim: wire_request(10),
                payloads: vec![payload.clone()],
            },
            WireCommandResult::QueueRecoveryAcknowledged {
                request: request.clone(),
                key,
                claim: wire_request(10),
            },
            WireCommandResult::RuntimeAttached {
                lease: lease.clone(),
            },
            WireCommandResult::SessionCommandsDiscovered {
                lease: lease.clone(),
                commands: vec![WireSessionCommand {
                    name: "skill:fixture".into(),
                    description: Some("Fixture command".into()),
                    input_hint: Some("argument".into()),
                    source: "prompt".into(),
                }],
            },
            WireCommandResult::Delivered(crate::session::WireDeliveryReceipt {
                lease: lease.clone(),
                request: request.clone(),
                prompt_version: Some(2),
            }),
            WireCommandResult::QueueControlled {
                receipt: crate::session::WireQueueControlReceipt {
                    kind: crate::session::WireQueueControlKind::StopWork,
                    recovery: crate::session::WireQueueControlRecovery::ControlClear,
                    lease: lease.clone(),
                    request: request.clone(),
                    operation: wire_request(8),
                    clear: Ok(crate::session::WireQueuedText {
                        steering: vec!["Steer".into()],
                        follow_up: vec!["Follow up".into()],
                        steering_images: vec![wire_image()],
                        follow_up_images: vec![wire_image()],
                    }),
                    abort: Some(Err(WireBackendError::invalid("abort refused"))),
                },
            },
            WireCommandResult::QueueItemChanged(crate::session::WireQueueItemReceipt {
                request: request.clone(),
                operation: wire_request(9),
                lease: lease.clone(),
                item: crate::session::WireQueueItemId {
                    lease: lease.clone(),
                    sequence: 3,
                },
                action: crate::session::WireQueueItemAction::Priority,
                disposition: crate::session::WireQueueItemDisposition::Recovered,
                recovery: vec![payload],
                error: Some(WireBackendError::invalid("item refused")),
            }),
            WireCommandResult::ObservationInspectionDispatched {
                lease: lease.clone(),
                request: crate::conversation::subagents::WireObservationInspectRequest {
                    request_id: "inspect-1".into(),
                    target: crate::conversation::subagents::WireObservationTarget {
                        identity: crate::conversation::subagents::WireObservationIdentity {
                            owner_session_uuid: "owner-1".into(),
                            provider_id: "provider-1".into(),
                            run_id: "run-1".into(),
                            node_id: "node-1".into(),
                        },
                        epoch: "epoch-1".into(),
                    },
                    limit: 25,
                },
            },
            WireCommandResult::ChildSteeringDispatched {
                lease: lease.clone(),
                request: crate::conversation::subagents::WireObservationSteerRequest {
                    request_id: "steer-1".into(),
                    target: crate::conversation::subagents::WireObservationTarget {
                        identity: crate::conversation::subagents::WireObservationIdentity {
                            owner_session_uuid: "owner-1".into(),
                            provider_id: "provider-1".into(),
                            run_id: "run-1".into(),
                            node_id: "node-1".into(),
                        },
                        epoch: "epoch-1".into(),
                    },
                    message: "Focus on tests".into(),
                    receipt_only: true,
                },
            },
            WireCommandResult::Released {
                lease: lease.clone(),
            },
            WireCommandResult::Prepared(crate::session::WireReleasePreparation {
                token: wire_token(),
                leases: vec![lease.clone()],
                openings: vec![crate::session::WirePreparedOpening {
                    session: session.clone(),
                    lease: Some(lease.clone()),
                    before: Some(1),
                    after: Some(2),
                }],
                registry,
            }),
            WireCommandResult::SessionClosePrepared {
                token: wire_token(),
                session: session.clone(),
                lease: Some(lease),
            },
        ]
    }

    #[test]
    fn every_command_result_has_a_deep_nonempty_fixture_and_roundtrips() {
        let results = deep_wire_results();
        assert_eq!(results.len(), 21);
        for result in results {
            let json = serde_json::to_value(&result).expect("serializing a result fixture");
            assert!(
                json.as_object().is_some_and(|object| !object.is_empty()),
                "result fixture is empty: {result:?}"
            );
            let decoded: WireCommandResult =
                serde_json::from_value(json).expect("decoding a result fixture");
            assert_eq!(decoded, result);
            result.to_api().expect("deep result fixture must convert");
        }
    }

    #[test]
    fn registry_naming_fences_are_required_exact_and_not_inferred_from_titles() {
        let naming = WireWorkspaceNaming {
            provenance: crate::workspace::naming::WireWorkspaceNameProvenance::LegacyPreserved,
            revision: 0,
            auto_name_settled: true,
        };
        let snapshot = WireRegistrySnapshot {
            version: None,
            archived_projects: vec![],
            host_name: None,
            projects: vec![],
            workspaces: vec![wire_definition()],
            workspace_naming: HashMap::from([("workspace".into(), naming)]),
        };
        let api = snapshot.to_api().unwrap();
        assert_eq!(WireRegistrySnapshot::from(&api), snapshot);
        let mut missing_field = serde_json::to_value(&snapshot).unwrap();
        missing_field
            .as_object_mut()
            .unwrap()
            .remove("workspace_naming");
        assert!(serde_json::from_value::<WireRegistrySnapshot>(missing_field).is_err());

        let mut missing = snapshot.clone();
        missing.workspace_naming.clear();
        assert_eq!(
            missing.to_api().unwrap_err().detail,
            "missing workspace naming fence"
        );
        let mut foreign = snapshot.clone();
        foreign.workspace_naming.insert(
            "foreign".into(),
            snapshot.workspace_naming["workspace"].clone(),
        );
        assert_eq!(
            foreign.to_api().unwrap_err().detail,
            "foreign workspace naming fence"
        );
        let mut duplicate = snapshot.clone();
        duplicate.workspaces.push(wire_definition());
        assert_eq!(
            duplicate.to_api().unwrap_err().detail,
            "duplicate workspace identity"
        );
        let mut inconsistent = snapshot;
        inconsistent
            .workspace_naming
            .get_mut("workspace")
            .unwrap()
            .auto_name_settled = false;
        assert_eq!(
            inconsistent.to_api().unwrap_err().detail,
            "inconsistent workspace naming settlement"
        );
    }

    #[test]
    fn workspace_rename_roundtrips_its_exact_target_and_independent_revisions() {
        let command = WireCommand::RenameWorkspace {
            workspace: wire_workspace(),
            expected_revision: 4,
            name: "Renamed".into(),
        };
        let api = api::Command::try_from(command.clone()).unwrap();
        assert_eq!(WireCommand::try_from(&api).unwrap(), command);
        let result = WireCommandResult::WorkspaceRenamed {
            workspace: wire_workspace(),
            name: "Renamed".into(),
            revision: 20,
            naming: WireWorkspaceNaming {
                provenance: crate::workspace::naming::WireWorkspaceNameProvenance::User,
                revision: 5,
                auto_name_settled: true,
            },
        };
        let api = result.to_api().unwrap();
        assert_eq!(WireCommandResult::try_from(&api).unwrap(), result);
        let json = serde_json::to_value(&result).unwrap();
        assert_eq!(
            serde_json::from_value::<WireCommandResult>(json).unwrap(),
            result
        );
    }

    #[test]
    fn workspace_rename_receipts_reject_uncommitted_or_inconsistent_names() {
        let valid = WireWorkspaceNaming {
            provenance: crate::workspace::naming::WireWorkspaceNameProvenance::User,
            revision: 5,
            auto_name_settled: true,
        };
        let receipt =
            |name: String, naming: WireWorkspaceNaming| WireCommandResult::WorkspaceRenamed {
                workspace: wire_workspace(),
                name,
                naming,
                revision: 20,
            };
        for name in [
            String::new(),
            " untrimmed".into(),
            "line\nbreak".into(),
            "界".repeat(86),
        ] {
            assert!(receipt(name, valid.clone()).to_api().is_err());
        }
        for naming in [
            WireWorkspaceNaming {
                revision: 0,
                ..valid.clone()
            },
            WireWorkspaceNaming {
                revision: 21,
                ..valid.clone()
            },
            WireWorkspaceNaming {
                auto_name_settled: false,
                ..valid.clone()
            },
            WireWorkspaceNaming {
                provenance: crate::workspace::naming::WireWorkspaceNameProvenance::Placeholder,
                auto_name_settled: false,
                ..valid.clone()
            },
            WireWorkspaceNaming {
                provenance: crate::workspace::naming::WireWorkspaceNameProvenance::FirstUserText,
                ..valid.clone()
            },
            WireWorkspaceNaming {
                provenance: crate::workspace::naming::WireWorkspaceNameProvenance::LegacyPreserved,
                ..valid
            },
        ] {
            assert!(receipt("Renamed".into(), naming).to_api().is_err());
        }
    }

    #[test]
    fn session_rename_requires_and_preserves_both_capture_fields() {
        let command = WireCommand::RenameSession {
            session: wire_session(),
            name: "captured rename".into(),
            expected_service: wire_service(),
            expected_opening_incarnation: 91,
        };
        let value = serde_json::to_value(&command).unwrap();
        for field in ["expected_service", "expected_opening_incarnation"] {
            let mut missing = value.clone();
            missing.as_object_mut().unwrap().remove(field);
            assert!(
                serde_json::from_value::<WireCommand>(missing).is_err(),
                "accepted missing {field}"
            );
        }
        let api = api::Command::try_from(command).unwrap();
        let round_trip = WireCommand::try_from(&api).unwrap();
        assert_eq!(serde_json::to_value(round_trip).unwrap(), value);
        let mut malformed = value;
        malformed["expected_service"]["backend"]["value"] = serde_json::json!("");
        let malformed: WireCommand = serde_json::from_value(malformed).unwrap();
        assert!(api::Command::try_from(malformed).is_err());
    }

    #[test]
    fn schema_mismatch_is_refused_at_the_request_and_bootstrap() {
        let request = WireQueryRequest {
            schema: crate::WIRE_SCHEMA_VERSION + 1,
            workspace: wire_workspace(),
            query: WireQuery::Registry,
        };
        let error = request
            .check_schema()
            .expect_err("a future schema is refused");
        assert_eq!(error.code, WireErrorCode::Unsupported);

        let bootstrap = WireBootstrap {
            schema: crate::WIRE_SCHEMA_VERSION + 1,
            service: wire_service(),
            capabilities: WireCapabilities::catalog(),
        };
        let error = bootstrap
            .check_schema()
            .expect_err("a future daemon schema is refused");
        assert_eq!(error.code, WireErrorCode::Unsupported);
    }

    fn octarium_wire_runtime_lease(
        lease: &api::identity::RuntimeLease,
    ) -> crate::lifecycle::WireRuntimeLease {
        crate::lifecycle::WireRuntimeLease::from(lease)
    }

    #[test]
    fn borrowed_history_serializers_match_owned_wire_bytes_across_every_entry_variant() {
        use octarium_domain::session::{
            history::{
                CanonicalEntryKind, EntryMeta, HistoryBatch, HistoryRaw, SessionEntry,
                SessionEntryKind,
            },
            hook::{HookEntry, HookEntryKind, HookObservation, HookRetention, HookState},
            message::{MessageBlock, MessageRole, NormalizedMessage},
            usage::UsageSnapshot,
        };

        let sample_message = |label: &str| {
            NormalizedMessage::new(
                MessageRole::Assistant,
                vec![
                    MessageBlock::Text(label.into()),
                    MessageBlock::ToolCall {
                        id: "call-1".into(),
                        name: "bash".into(),
                        arguments: serde_json::json!({"cmd": "ls", "nested": [1, true, "雪🦀"]})
                            .into(),
                        argument_buffer: String::new(),
                    },
                ],
                serde_json::json!({"role": "assistant", "label": label}),
            )
        };

        let entries = vec![
            SessionEntry {
                meta: {
                    let mut meta = EntryMeta::new(
                        Some("e-0".into()),
                        None,
                        Some("2026-11-24T18:00:00Z".into()),
                        HistoryRaw::compact(serde_json::json!({
                            "type": "message",
                            "blob": "雪🦀".repeat(1_500),
                            "num": 42,
                        })),
                    );
                    meta.canonical_kind = CanonicalEntryKind::Message;
                    meta
                },
                kind: SessionEntryKind::Message(sample_message("msg")),
            },
            SessionEntry {
                meta: EntryMeta::new(None, Some("e-0".into()), None, serde_json::json!({"k": 1})),
                kind: SessionEntryKind::ModelChange {
                    provider: Some("anthropic".into()),
                    model_id: None,
                },
            },
            SessionEntry {
                meta: EntryMeta::without_raw(Some("e-2".into()), Some("e-0".into()), None),
                kind: SessionEntryKind::ThinkingLevelChange {
                    level: Some("high".into()),
                },
            },
            SessionEntry {
                meta: EntryMeta::without_raw(Some("e-3".into()), None, None),
                kind: SessionEntryKind::Usage,
            },
            SessionEntry {
                meta: EntryMeta::without_raw(Some("e-4".into()), None, None),
                kind: SessionEntryKind::ContextMetadata,
            },
            SessionEntry {
                meta: EntryMeta::without_raw(Some("e-5".into()), None, None),
                kind: SessionEntryKind::CustomState {
                    custom_type: Some("codemode-store".into()),
                },
            },
            SessionEntry {
                meta: {
                    let mut meta = EntryMeta::without_raw(Some("e-6".into()), None, None);
                    meta.canonical_kind = CanonicalEntryKind::Message;
                    meta
                },
                kind: SessionEntryKind::CustomMessage(sample_message("custom")),
            },
            SessionEntry {
                meta: EntryMeta::without_raw(Some("e-7".into()), None, None),
                kind: SessionEntryKind::Label,
            },
            SessionEntry {
                meta: {
                    let mut meta = EntryMeta::without_raw(Some("e-8".into()), None, None);
                    meta.canonical_kind = CanonicalEntryKind::Other;
                    meta
                },
                kind: SessionEntryKind::SessionInfo {
                    name: Some("renamed".into()),
                },
            },
            SessionEntry {
                meta: EntryMeta::without_raw(Some("e-9".into()), None, None),
                kind: SessionEntryKind::BranchSummary(sample_message("branch")),
            },
            SessionEntry {
                meta: EntryMeta::without_raw(Some("e-10".into()), None, None),
                kind: SessionEntryKind::Compaction(sample_message("compaction")),
            },
            SessionEntry {
                meta: EntryMeta::without_raw(Some("e-11".into()), None, None),
                kind: SessionEntryKind::CompactionMarker,
            },
            SessionEntry {
                meta: EntryMeta::without_raw(None, None, Some("2026-11-24T00:00:00Z".into())),
                kind: SessionEntryKind::SessionHeader,
            },
            SessionEntry {
                meta: EntryMeta::without_raw(Some("e-13".into()), None, None),
                kind: SessionEntryKind::Unknown {
                    entry_type: Some("future_record".into()),
                },
            },
        ];

        let session = api::SessionKey {
            workspace: api::WorkspaceKey {
                backend: api::BackendId::parse("local").unwrap(),
                workspace: WorkspaceId::parse("ws-1").unwrap(),
            },
            session: SessionId::new("sess-1"),
        };
        let service = api::ServiceId {
            backend: api::BackendId::parse("local").unwrap(),
            epoch: u128::MAX - 7,
        };
        let page = api::SessionHistoryPage {
            session,
            service,
            incarnation: 42,
            view: "hp-view".into(),
            entries: entries.clone(),
            next_older: Some("hp-older".into()),
            continuity: None,
            source_bytes: 123_456,
            scanned_bytes: 234_567,
        };
        let owned_page = WireQueryResult::SessionHistoryPage((&page).into());
        let borrowed_page = BorrowedQueryResult::session_history_page(&page);
        assert_eq!(
            serde_json::to_vec(&borrowed_page).unwrap(),
            serde_json::to_vec(&owned_page).unwrap()
        );

        let mut usage = UsageSnapshot::default();
        usage.provider = Some("anthropic".into());
        usage.model = Some("claude".into());
        usage.context_tokens = Some(50);
        usage.total.input = 10;
        usage.total.output = 20;
        usage.total.total = 30;
        let batch = HistoryBatch {
            entries,
            leaf_id: Some("e-13".into()),
            usage: Some(usage),
            hooks: vec![HookObservation {
                id: "1".into(),
                event_name: "pre-tool".into(),
                state: HookState::Running,
                entries: vec![HookEntry {
                    kind: HookEntryKind::Context,
                    text: "done".into(),
                }],
                status_message: Some("running".into()),
                duration: Some(std::time::Duration::from_millis(42)),
                live: true,
                raw: serde_json::json!({"hook": true}),
            }],
            hook_retention: Some(HookRetention {
                source_id: "src-1".into(),
                revision: 3,
                retained_ids: vec!["1".into()],
                omitted_observations: 2,
                live: false,
            }),
        };
        let owned_batch = WireQueryResult::History((&batch).into());
        let borrowed_batch = BorrowedQueryResult::history(&batch);
        assert_eq!(
            serde_json::to_vec(&borrowed_batch).unwrap(),
            serde_json::to_vec(&owned_batch).unwrap()
        );
    }
}
