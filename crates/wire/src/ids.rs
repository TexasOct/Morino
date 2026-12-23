//! Identity and path vocabulary that crosses the socket.
//!
//! Every type here is plain owned data. Conversion into `octarium-api` validates
//! the bytes a peer sent; conversion out of it cannot fail.

use std::path::{Path, PathBuf};

use octarium_api::{
    BackendId, FileKey, RequestId, ServiceId, SessionKey, WorkspaceKey,
    identity::{PreparationToken, ResourceKey},
    terminal_agents::{
        TerminalAgentCoverage, TerminalAgentLifecycle, TerminalAgentSnapshot, TerminalAgentTurn,
        TerminalAgentWork,
    },
};
use octarium_domain::{
    SessionId,
    workspace::{TerminalAgentKind, WorkspaceFileId, WorkspaceId, WorkspaceTerminalId},
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::WireBackendError;

/// Serializes a `u128` as a decimal string. JSON numbers stop at `u64`, while a
/// service epoch packs a 64-bit clock/process prefix and a 64-bit sequence.
pub(crate) mod u128_text {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(value: &u128, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&value.to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u128, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse()
            .map_err(|error| D::Error::custom(format!("service epoch: {error}")))
    }
}

/// One backend process, as reported by the daemon's bootstrap answer.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireBackendId {
    pub value: String,
}

impl WireBackendId {
    pub fn from_api(value: &BackendId) -> Self {
        Self {
            value: value.as_str().to_owned(),
        }
    }

    /// Parse the bytes a peer sent, with the backend's own rules.
    pub fn to_api(&self) -> Result<BackendId, WireBackendError> {
        BackendId::parse(self.value.clone())
            .map_err(|reason| WireBackendError::invalid(format!("backend id: {reason}")))
    }
}

/// One backend incarnation. A cache keyed by an older epoch is void.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireServiceId {
    pub backend: WireBackendId,
    #[serde(with = "u128_text")]
    pub epoch: u128,
}

impl WireServiceId {
    pub fn to_api(&self) -> Result<ServiceId, WireBackendError> {
        Ok(ServiceId {
            backend: self.backend.to_api()?,
            epoch: self.epoch,
        })
    }
}

impl From<&ServiceId> for WireServiceId {
    fn from(value: &ServiceId) -> Self {
        Self {
            backend: WireBackendId::from_api(&value.backend),
            epoch: value.epoch,
        }
    }
}

/// A user-visible path, always UTF-8. The daemon owns the filesystem.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct WirePath(String);

impl<'de> Deserialize<'de> for WirePath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = <String as Deserialize>::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl WirePath {
    pub fn new(value: impl Into<String>) -> Result<Self, WireBackendError> {
        let value = value.into();
        if value.is_empty() {
            return Err(WireBackendError::invalid("path is empty"));
        }
        if value.chars().any(char::is_control) {
            return Err(WireBackendError::invalid(
                "path contains a control character",
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    pub fn to_path_buf(&self) -> PathBuf {
        PathBuf::from(&self.0)
    }

    pub fn from_path(path: &Path) -> Result<Self, WireBackendError> {
        let value = path
            .to_str()
            .ok_or_else(|| WireBackendError::invalid("path is not UTF-8"))?;
        Self::new(value)
    }
}

/// One registered workspace: a backend plus the workspace's local id.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireWorkspaceKey {
    pub backend: String,
    pub workspace: String,
}

impl WireWorkspaceKey {
    pub fn to_api(&self) -> Result<WorkspaceKey, WireBackendError> {
        let backend = BackendId::parse(self.backend.clone())
            .map_err(|reason| WireBackendError::invalid(format!("backend id: {reason}")))?;
        let workspace = WorkspaceId::parse(self.workspace.clone())
            .map_err(|error| WireBackendError::invalid(format!("workspace id: {error}")))?;
        Ok(WorkspaceKey { backend, workspace })
    }
}

impl From<&WorkspaceKey> for WireWorkspaceKey {
    fn from(value: &WorkspaceKey) -> Self {
        Self {
            backend: value.backend.as_str().to_owned(),
            workspace: value.workspace.as_str().to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireSessionKey {
    pub workspace: WireWorkspaceKey,
    pub session: String,
}

impl WireSessionKey {
    pub fn to_api(&self) -> Result<SessionKey, WireBackendError> {
        Ok(SessionKey {
            workspace: self.workspace.to_api()?,
            session: SessionId::new(self.session.clone()),
        })
    }
}

impl From<&SessionKey> for WireSessionKey {
    fn from(value: &SessionKey) -> Self {
        Self {
            workspace: WireWorkspaceKey::from(&value.workspace),
            session: value.session.0.clone(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct BorrowedBackendId<'a> {
    value: &'a str,
}

impl<'a> From<&'a BackendId> for BorrowedBackendId<'a> {
    fn from(value: &'a BackendId) -> Self {
        Self {
            value: value.as_str(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct BorrowedServiceId<'a> {
    backend: BorrowedBackendId<'a>,
    #[serde(with = "u128_text")]
    epoch: u128,
}

impl<'a> From<&'a ServiceId> for BorrowedServiceId<'a> {
    fn from(value: &'a ServiceId) -> Self {
        Self {
            backend: (&value.backend).into(),
            epoch: value.epoch,
        }
    }
}

#[derive(Serialize)]
pub(crate) struct BorrowedWorkspaceKey<'a> {
    backend: &'a str,
    workspace: &'a str,
}

impl<'a> From<&'a WorkspaceKey> for BorrowedWorkspaceKey<'a> {
    fn from(value: &'a WorkspaceKey) -> Self {
        Self {
            backend: value.backend.as_str(),
            workspace: value.workspace.as_str(),
        }
    }
}

#[derive(Serialize)]
pub(crate) struct BorrowedSessionKey<'a> {
    workspace: BorrowedWorkspaceKey<'a>,
    session: &'a str,
}

impl<'a> From<&'a SessionKey> for BorrowedSessionKey<'a> {
    fn from(value: &'a SessionKey) -> Self {
        Self {
            workspace: (&value.workspace).into(),
            session: value.session.0.as_str(),
        }
    }
}

/// A workspace-relative file id. Never an absolute host path.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct WireWorkspaceFileId(String);

impl<'de> Deserialize<'de> for WireWorkspaceFileId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = <String as Deserialize>::deserialize(deserializer)?;
        Self::new(value).map_err(serde::de::Error::custom)
    }
}

impl WireWorkspaceFileId {
    pub fn new(value: impl Into<String>) -> Result<Self, WireBackendError> {
        let value = value.into();
        if value.is_empty() {
            return Err(WireBackendError::invalid("file id is empty"));
        }
        if value.chars().any(char::is_control) {
            return Err(WireBackendError::invalid(
                "file id contains a control character",
            ));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn to_api(&self) -> Result<WorkspaceFileId, WireBackendError> {
        WorkspaceFileId::new(&self.0)
            .map_err(|error| WireBackendError::invalid(format!("file id: {error}")))
    }

    pub fn from_api(value: &WorkspaceFileId) -> Result<Self, WireBackendError> {
        let value = value
            .as_path()
            .to_str()
            .ok_or_else(|| WireBackendError::invalid("file id is not UTF-8"))?;
        Self::new(value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireFileKey {
    pub workspace: WireWorkspaceKey,
    pub file: WireWorkspaceFileId,
}

impl WireFileKey {
    pub fn to_api(&self) -> Result<FileKey, WireBackendError> {
        Ok(FileKey {
            workspace: self.workspace.to_api()?,
            file: self.file.to_api()?,
        })
    }
}

impl From<&FileKey> for WireFileKey {
    fn from(value: &FileKey) -> Self {
        Self {
            workspace: WireWorkspaceKey::from(&value.workspace),
            file: WireWorkspaceFileId::from_api(&value.file).expect("workspace file ids are UTF-8"),
        }
    }
}

/// Identity of one accepted request. The daemon retains its outcome under it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WireRequestId {
    pub service: WireServiceId,
    pub sequence: u64,
}

impl WireRequestId {
    pub fn to_api(&self) -> Result<RequestId, WireBackendError> {
        Ok(RequestId {
            service: self.service.to_api()?,
            sequence: self.sequence,
        })
    }
}

impl From<&RequestId> for WireRequestId {
    fn from(value: &RequestId) -> Self {
        Self {
            service: WireServiceId::from(&value.service),
            sequence: value.sequence,
        }
    }
}

/// The daemon's own handle for a prepared release or close. Opaque to clients.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WirePreparationToken {
    pub service: WireServiceId,
    pub sequence: u64,
    pub revision: u64,
}

impl WirePreparationToken {
    pub fn to_api(&self) -> Result<PreparationToken, WireBackendError> {
        Ok(PreparationToken {
            service: self.service.to_api()?,
            sequence: self.sequence,
            revision: self.revision,
        })
    }
}

impl From<&PreparationToken> for WirePreparationToken {
    fn from(value: &PreparationToken) -> Self {
        Self {
            service: WireServiceId::from(&value.service),
            sequence: value.sequence,
            revision: value.revision,
        }
    }
}

/// A backend resource an error or subscription names.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireResourceKey {
    Backend { backend: WireBackendId },
    Workspace { workspace: WireWorkspaceKey },
    Session { session: WireSessionKey },
    File { file: WireFileKey },
}

impl WireResourceKey {
    pub fn to_api(&self) -> Result<ResourceKey, WireBackendError> {
        Ok(match self {
            Self::Backend { backend } => ResourceKey::Backend(backend.to_api()?),
            Self::Workspace { workspace } => ResourceKey::Workspace(workspace.to_api()?),
            Self::Session { session } => ResourceKey::Session(session.to_api()?),
            Self::File { file } => ResourceKey::File(file.to_api()?),
        })
    }
}

impl From<&ResourceKey> for WireResourceKey {
    fn from(value: &ResourceKey) -> Self {
        match value {
            ResourceKey::Backend(backend) => Self::Backend {
                backend: WireBackendId::from_api(backend),
            },
            ResourceKey::Workspace(workspace) => Self::Workspace {
                workspace: WireWorkspaceKey::from(workspace),
            },
            ResourceKey::Session(session) => Self::Session {
                session: WireSessionKey::from(session),
            },
            ResourceKey::File(file) => Self::File {
                file: WireFileKey::from(file),
            },
        }
    }
}

/// Adapter-owned terminal evidence. `run` is kept as plain fields.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTerminalAgentSnapshot {
    pub service: WireServiceId,
    pub terminal: String,
    pub generation: u64,
    pub workspace: WireWorkspaceKey,
    pub kind: String,
    pub lifecycle: String,
    pub work: String,
    pub coverage: String,
    pub last_turn: String,
    pub revision: u64,
    pub exit_code: Option<u32>,
    pub session_name: Option<String>,
    pub resume_locator: Option<String>,
    pub resume_observed: bool,
}

impl WireTerminalAgentSnapshot {
    pub fn from_api(value: &TerminalAgentSnapshot) -> Result<Self, WireBackendError> {
        Ok(Self {
            service: WireServiceId::from(&value.run.service),
            terminal: value.run.terminal.as_str().to_owned(),
            generation: value.run.generation,
            workspace: WireWorkspaceKey::from(&value.workspace),
            kind: terminal_kind(&value.kind)?,
            lifecycle: terminal_lifecycle_name(&value.lifecycle)?,
            work: terminal_work_name(&value.work)?,
            coverage: terminal_coverage_name(&value.coverage)?,
            last_turn: terminal_turn_name(&value.last_turn)?,
            revision: value.revision,
            exit_code: value.exit_code,
            session_name: value.session_name.clone(),
            resume_locator: value.resume_locator.clone(),
            resume_observed: value.resume_observed,
        })
    }

    pub fn to_api(&self) -> Result<TerminalAgentSnapshot, WireBackendError> {
        use octarium_api::terminal_agents::TerminalAgentRunId;
        let mut snapshot = TerminalAgentSnapshot::starting(
            TerminalAgentRunId::new(
                self.service.to_api()?,
                WorkspaceTerminalId::parse(self.terminal.clone())
                    .map_err(|error| WireBackendError::invalid(format!("terminal id: {error}")))?,
                self.generation,
            ),
            self.workspace.to_api()?,
            terminal_kind_from_wire(&self.kind)?,
        );
        snapshot.lifecycle = terminal_lifecycle_from_wire(&self.lifecycle)?;
        snapshot.work = terminal_work_from_wire(&self.work)?;
        snapshot.coverage = terminal_coverage_from_wire(&self.coverage)?;
        snapshot.last_turn = terminal_turn_from_wire(&self.last_turn)?;
        snapshot.revision = self.revision;
        snapshot.exit_code = self.exit_code;
        snapshot.session_name = self.session_name.clone();
        snapshot.resume_locator = self.resume_locator.clone();
        snapshot.resume_observed = self.resume_observed;
        Ok(snapshot)
    }
}

/// Stable snake_case spellings for the non-serde domain enums. The boundary
/// spells every variant explicitly so adding one is a compile error here.
pub fn terminal_lifecycle_name(value: &TerminalAgentLifecycle) -> Result<String, WireBackendError> {
    Ok(match value {
        TerminalAgentLifecycle::Starting => "starting",
        TerminalAgentLifecycle::Alive => "alive",
        TerminalAgentLifecycle::Stopping => "stopping",
        TerminalAgentLifecycle::Exited => "exited",
        TerminalAgentLifecycle::StartFailed => "start_failed",
    }
    .to_owned())
}

pub fn terminal_lifecycle_from_wire(
    value: &str,
) -> Result<TerminalAgentLifecycle, WireBackendError> {
    Ok(match value {
        "starting" => TerminalAgentLifecycle::Starting,
        "alive" => TerminalAgentLifecycle::Alive,
        "stopping" => TerminalAgentLifecycle::Stopping,
        "exited" => TerminalAgentLifecycle::Exited,
        "start_failed" => TerminalAgentLifecycle::StartFailed,
        other => {
            return Err(WireBackendError::invalid(format!(
                "terminal lifecycle {other}"
            )));
        }
    })
}

pub fn terminal_work_name(value: &TerminalAgentWork) -> Result<String, WireBackendError> {
    Ok(match value {
        TerminalAgentWork::Unknown => "unknown",
        TerminalAgentWork::Ready => "ready",
        TerminalAgentWork::Working => "working",
        TerminalAgentWork::WaitingForInput => "waiting_for_input",
        TerminalAgentWork::WaitingForPermission => "waiting_for_permission",
    }
    .to_owned())
}

pub fn terminal_work_from_wire(value: &str) -> Result<TerminalAgentWork, WireBackendError> {
    Ok(match value {
        "unknown" => TerminalAgentWork::Unknown,
        "ready" => TerminalAgentWork::Ready,
        "working" => TerminalAgentWork::Working,
        "waiting_for_input" => TerminalAgentWork::WaitingForInput,
        "waiting_for_permission" => TerminalAgentWork::WaitingForPermission,
        other => return Err(WireBackendError::invalid(format!("terminal work {other}"))),
    })
}

pub fn terminal_coverage_name(value: &TerminalAgentCoverage) -> Result<String, WireBackendError> {
    Ok(match value {
        TerminalAgentCoverage::Healthy => "healthy",
        TerminalAgentCoverage::Partial => "partial",
        TerminalAgentCoverage::Disconnected => "disconnected",
        TerminalAgentCoverage::Unsupported => "unsupported",
    }
    .to_owned())
}

pub fn terminal_coverage_from_wire(value: &str) -> Result<TerminalAgentCoverage, WireBackendError> {
    Ok(match value {
        "healthy" => TerminalAgentCoverage::Healthy,
        "partial" => TerminalAgentCoverage::Partial,
        "disconnected" => TerminalAgentCoverage::Disconnected,
        "unsupported" => TerminalAgentCoverage::Unsupported,
        other => {
            return Err(WireBackendError::invalid(format!(
                "terminal coverage {other}"
            )));
        }
    })
}

pub fn terminal_turn_name(value: &TerminalAgentTurn) -> Result<String, WireBackendError> {
    Ok(match value {
        TerminalAgentTurn::Unknown => "unknown",
        TerminalAgentTurn::InProgress => "in_progress",
        TerminalAgentTurn::Ended => "ended",
        TerminalAgentTurn::Failed => "failed",
        TerminalAgentTurn::Interrupted => "interrupted",
    }
    .to_owned())
}

pub fn terminal_turn_from_wire(value: &str) -> Result<TerminalAgentTurn, WireBackendError> {
    Ok(match value {
        "unknown" => TerminalAgentTurn::Unknown,
        "in_progress" => TerminalAgentTurn::InProgress,
        "ended" => TerminalAgentTurn::Ended,
        "failed" => TerminalAgentTurn::Failed,
        "interrupted" => TerminalAgentTurn::Interrupted,
        other => return Err(WireBackendError::invalid(format!("terminal turn {other}"))),
    })
}

/// Stable names for [`TerminalAgentKind`]. The wire boundary spells the variants
/// explicitly and refuses anything else.
pub fn terminal_kind(kind: &TerminalAgentKind) -> Result<String, WireBackendError> {
    let name = match kind {
        TerminalAgentKind::Pi => "pi",
        TerminalAgentKind::Codex => "codex",
        TerminalAgentKind::ClaudeCode => "claude_code",
        TerminalAgentKind::OpenCode => "open_code",
        TerminalAgentKind::Antigravity => "antigravity",
        TerminalAgentKind::Kilo => "kilo",
        TerminalAgentKind::Cursor => "cursor",
        TerminalAgentKind::Copilot => "copilot",
        TerminalAgentKind::Droid => "droid",
    };
    Ok(name.to_owned())
}

pub fn terminal_kind_from_wire(kind: &str) -> Result<TerminalAgentKind, WireBackendError> {
    match kind {
        "pi" => Ok(TerminalAgentKind::Pi),
        "codex" => Ok(TerminalAgentKind::Codex),
        "claude_code" => Ok(TerminalAgentKind::ClaudeCode),
        "open_code" => Ok(TerminalAgentKind::OpenCode),
        "antigravity" => Ok(TerminalAgentKind::Antigravity),
        "kilo" => Ok(TerminalAgentKind::Kilo),
        "cursor" => Ok(TerminalAgentKind::Cursor),
        "copilot" => Ok(TerminalAgentKind::Copilot),
        "droid" => Ok(TerminalAgentKind::Droid),
        other => Err(WireBackendError::invalid(format!(
            "terminal agent kind {other}"
        ))),
    }
}
