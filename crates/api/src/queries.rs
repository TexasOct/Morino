use std::{path::PathBuf, sync::Arc};

use octarium_domain::{
    files::FileFingerprint,
    session::history::HistoryBatch,
    workspace::{ProjectId, WorkspaceFileId},
};

use crate::{
    commands::ReleasePreparation,
    files::{DirectoryEntry, EditableText, Preview, WorkspaceFileMatch},
    identity::{FileKey, PreparationToken, RequestId, SessionKey, WorkspaceKey},
    requests::RetainedOutcome,
    session::MessageKey,
    snapshots::{
        AgentOption, ProjectAgentSettings, RegistrySnapshot, ReleaseProgress, SessionRecord,
        SessionSnapshot, SettingsSnapshot,
    },
    terminal_agents::TerminalAgentStates,
};

#[derive(Clone, Debug)]
pub enum Query {
    TerminalAgents {
        workspace: WorkspaceKey,
    },
    Registry,
    Agents,
    ProjectAgentSettings {
        project: ProjectId,
        agent: Option<String>,
    },
    SessionCommandCatalog {
        session: SessionKey,
    },
    SessionCommands {
        session: SessionKey,
    },
    DiscoverSessions {
        workspace: WorkspaceKey,
    },
    Session {
        session: SessionKey,
    },
    History {
        session: SessionKey,
        since: Option<String>,
    },
    /// Retrieve a bounded page containing this exact committed message, never a tail fallback.
    SessionHistoryAround {
        target: MessageKey,
    },
    /// Bounded read-only native source view; None opens a frozen tail.
    /// `anchor` (a native entry id, tail only) starts the tail strictly before
    /// that entry, so entries the caller already holds are not re-read. It is
    /// ignored when `before` is set. Legacy reads fall back to EOF when the
    /// anchor cannot be resolved. `strict_anchor` requires a usable `anchor`
    /// and no `before`, and fails without reading EOF if it cannot be placed.
    SessionHistoryPage {
        session: SessionKey,
        before: Option<String>,
        anchor: Option<String>,
        strict_anchor: bool,
    },
    /// Reads scoped saved history while leaving retained-session membership
    /// unchanged. The Backend validates the source and owns the read lifecycle.
    PreviewSessionHistory {
        session: SessionKey,
        source: PathBuf,
    },
    Settings {
        session: SessionKey,
    },
    ResolveFile {
        workspace: WorkspaceKey,
        path: WorkspaceFileId,
    },
    ListDirectory {
        workspace: WorkspaceKey,
        path: Option<WorkspaceFileId>,
    },
    /// Bounded, `.gitignore`-aware workspace file search for composer `@` lookup.
    SearchWorkspaceFiles {
        workspace: WorkspaceKey,
        query: String,
        limit: u16,
    },
    PreviewFile {
        file: FileKey,
    },
    LoadFile {
        file: FileKey,
        generation: u64,
    },
    StatFile {
        file: FileKey,
        generation: u64,
    },
    /// Daemon-local preflight while admission is fenced.
    CheckWorkspaceArchive,
    ValidateWorkspaceRelease {
        token: PreparationToken,
    },
    WorkspaceReleaseProgress {
        token: PreparationToken,
    },
    RequestOutcome {
        request: RequestId,
    },
}
#[derive(Clone, Debug)]
pub enum QueryResult {
    WorkspaceArchiveReady,
    TerminalAgents(TerminalAgentStates),
    Registry(RegistrySnapshot),
    Agents(Vec<AgentOption>),
    ProjectAgentSettings(Box<ProjectAgentSettings>),
    SessionCommands(Vec<String>),
    SessionCommandCatalog(Vec<SessionCommand>),
    Sessions(Vec<SessionRecord>),
    Session(Box<SessionSnapshot>),
    History(HistoryBatch),
    SessionHistoryPage(Arc<crate::session::history_page::SessionHistoryPage>),
    /// Polls and retained receipts share the worker-projected immutable history.
    SessionHistoryPreview(Arc<crate::session::history_preview::SessionHistoryPreview>),
    Settings(Box<SettingsSnapshot>),
    FileResolved(FileKey),
    Directory(Vec<DirectoryEntry>),
    WorkspaceFiles(Vec<WorkspaceFileMatch>),
    Preview(Preview),
    FileLoaded {
        generation: u64,
        text: EditableText,
    },
    FileStat {
        file: FileKey,
        generation: u64,
        fingerprint: FileFingerprint,
    },
    ReleaseValidated(ReleasePreparation),
    ReleaseProgress(ReleaseProgress),
    RequestOutcome(RetainedOutcome),
}

/// Actual resource command metadata reported by Pi, without native UI actions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionCommand {
    pub name: String,
    pub description: Option<String>,
    /// Display-only argument guidance from the advertised command inventory.
    pub input_hint: Option<String>,
    pub source: String,
}

impl From<&str> for SessionCommand {
    fn from(name: &str) -> Self {
        Self {
            name: name.into(),
            description: None,
            input_hint: None,
            source: "extension".into(),
        }
    }
}
