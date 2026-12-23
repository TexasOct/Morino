//! Wire query variants, results, and borrowed serializers.

use std::sync::Arc;

use octarium_api::{
    commands::ReleasePreparation,
    files::{EditableText, MAX_WORKSPACE_FILE_SEARCH_LIMIT, MAX_WORKSPACE_FILE_SEARCH_QUERY_BYTES},
    queries::{Query, QueryResult},
    snapshots::SessionSnapshot,
};
use octarium_domain::{
    session::history::HistoryBatch,
    workspace::{ProjectId, WorkspaceFileId},
};
use serde::{Deserialize, Serialize};

use super::{WireAgentOption, WireRegistrySnapshot, WireSessionCommand, WireSessionRecord};
use crate::{
    conversation::{
        BorrowedHistoryBatch, BorrowedSessionHistoryPage, WireHistoryBatch, WireSessionHistoryPage,
        WireSessionHistoryPreview,
    },
    error::WireBackendError,
    files::{
        WireDirectoryEntry, WireFileLoaded, WireFileStat, WirePreview, WireWorkspaceFileMatch,
    },
    ids::{
        WireFileKey, WirePath, WirePreparationToken, WireRequestId, WireSessionKey,
        WireTerminalAgentSnapshot, WireWorkspaceFileId, WireWorkspaceKey,
    },
    lifecycle::{WireProjectAgentSettings, WireRetainedOutcome, WireSettingsSnapshot},
    session::{WireMessageKey, WireReleasePreparation, WireReleaseProgress, WireSessionSnapshot},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    SearchWorkspaceFiles {
        workspace: WireWorkspaceKey,
        query: String,
        limit: u16,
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
            WireQuery::SearchWorkspaceFiles {
                workspace,
                query,
                limit,
            } => {
                if query.len() > MAX_WORKSPACE_FILE_SEARCH_QUERY_BYTES {
                    return Err(WireBackendError::invalid("search query exceeds byte limit"));
                }
                if limit == 0 || limit > MAX_WORKSPACE_FILE_SEARCH_LIMIT {
                    return Err(WireBackendError::invalid("search limit out of bounds"));
                }
                Query::SearchWorkspaceFiles {
                    workspace: workspace.to_api()?,
                    query,
                    limit,
                }
            }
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
                project: super::project_id(&project)?,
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
            Query::SearchWorkspaceFiles {
                workspace,
                query,
                limit,
            } => {
                if query.len() > MAX_WORKSPACE_FILE_SEARCH_QUERY_BYTES {
                    return Err(WireBackendError::invalid("search query exceeds byte limit"));
                }
                if *limit == 0 || *limit > MAX_WORKSPACE_FILE_SEARCH_LIMIT {
                    return Err(WireBackendError::invalid("search limit out of bounds"));
                }
                Self::SearchWorkspaceFiles {
                    workspace: WireWorkspaceKey::from(workspace),
                    query: query.clone(),
                    limit: *limit,
                }
            }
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum WireQueryResult {
    Registry(WireRegistrySnapshot),
    Agents(Vec<WireAgentOption>),
    Sessions(Vec<WireSessionRecord>),
    SessionCommands(Vec<String>),
    SessionCommandCatalog(Vec<WireSessionCommand>),
    FileResolved(WireFileKey),
    Directory(Vec<WireDirectoryEntry>),
    WorkspaceFiles(Vec<WireWorkspaceFileMatch>),
    Preview(WirePreview),
    FileLoaded(WireFileLoaded),
    FileStat(WireFileStat),
    TerminalAgents(Vec<WireTerminalAgentSnapshot>),
    ProjectAgentSettings(WireProjectAgentSettings),
    Session(Box<WireSessionSnapshot>),
    History(WireHistoryBatch),
    SessionHistoryPreview(WireSessionHistoryPreview),
    SessionHistoryPage(WireSessionHistoryPage),
    Settings(WireSettingsSnapshot),
    ReleaseValidated(WireReleasePreparation),
    ReleaseProgress(WireReleaseProgress),
    RequestOutcome(WireRetainedOutcome),
}

/// Serialize-only view for large history replies, avoiding full DTO clones.
#[derive(Serialize)]
#[serde(transparent)]
pub struct BorrowedQueryResult<'a>(BorrowedQueryResultKind<'a>);

#[derive(Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
enum BorrowedQueryResultKind<'a> {
    History(BorrowedHistoryBatch<'a>),
    SessionHistoryPage(BorrowedSessionHistoryPage<'a>),
}

impl<'a> BorrowedQueryResult<'a> {
    pub fn history(batch: &'a HistoryBatch) -> Self {
        Self(BorrowedQueryResultKind::History(batch.into()))
    }

    pub fn session_history_page(page: &'a octarium_api::SessionHistoryPage) -> Self {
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
            QueryResult::WorkspaceFiles(entries) => {
                Self::WorkspaceFiles(entries.iter().map(WireWorkspaceFileMatch::from).collect())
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
                Self::ReleaseProgress(WireReleaseProgress::try_from(progress)?)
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
            WireQueryResult::WorkspaceFiles(entries) => QueryResult::WorkspaceFiles(
                entries
                    .into_iter()
                    .map(|entry| entry.to_api())
                    .collect::<Result<_, _>>()?,
            ),
            WireQueryResult::Preview(preview) => QueryResult::Preview((&preview).into()),
            WireQueryResult::FileLoaded(loaded) => QueryResult::FileLoaded {
                generation: loaded.generation,
                text: EditableText {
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
            WireQueryResult::Session(snapshot) => {
                QueryResult::Session(Box::new(SessionSnapshot::try_from(*snapshot)?))
            }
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
            WireQueryResult::ReleaseValidated(preparation) => {
                QueryResult::ReleaseValidated(ReleasePreparation::try_from(preparation)?)
            }
            WireQueryResult::ReleaseProgress(progress) => QueryResult::ReleaseProgress(
                octarium_api::snapshots::ReleaseProgress::try_from(progress)?,
            ),
            WireQueryResult::RequestOutcome(outcome) => {
                QueryResult::RequestOutcome(outcome.to_api()?)
            }
        })
    }
}
