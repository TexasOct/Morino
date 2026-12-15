use std::{
    fmt,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::session::identity::SessionId;

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ProjectId(String);

impl ProjectId {
    /// Parse a persisted project root without filesystem access.
    pub fn from_persisted_path(path: &Path) -> Result<Self, IdentityError> {
        if !path.is_absolute() || !is_normalized(path) {
            return Err(IdentityError::WorkspaceRootNotCanonical);
        }
        let value = path.to_str().ok_or(IdentityError::WorkspaceRootNotUtf8)?;
        if value.len() > 4096 || value.chars().any(char::is_control) {
            return Err(IdentityError::WorkspaceRootNotCanonical);
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }
}

impl fmt::Display for ProjectId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl Serialize for ProjectId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ProjectId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::from_persisted_path(Path::new(&value)).map_err(de::Error::custom)
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WorkspaceId(String);
impl WorkspaceId {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self::from_generated(format!(
            "ws-{:x}-{:x}-{:x}",
            std::process::id(),
            time,
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    pub fn parse(value: impl Into<String>) -> Result<Self, IdentityError> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 128
            || value.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(IdentityError::InvalidWorkspaceId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Construct a generated live identity at the application boundary.
    pub(crate) fn from_generated(value: String) -> Self {
        Self(value)
    }
}

impl fmt::Display for WorkspaceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Default for WorkspaceId {
    fn default() -> Self {
        Self::new()
    }
}

impl Serialize for WorkspaceId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for WorkspaceId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(d)?).map_err(de::Error::custom)
    }
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct WorkspaceFileId(PathBuf);

impl WorkspaceFileId {
    pub fn new(relative_path: impl AsRef<Path>) -> Result<Self, IdentityError> {
        let relative_path = relative_path.as_ref();
        let mut normalized = PathBuf::new();
        for component in relative_path.components() {
            match component {
                Component::Normal(part) => normalized.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(IdentityError::InvalidWorkspaceRelativePath);
                }
            }
        }
        if normalized.as_os_str().is_empty() {
            return Err(IdentityError::EmptyWorkspaceRelativePath);
        }
        if normalized.to_str().is_none() {
            return Err(IdentityError::WorkspaceRelativePathNotUtf8);
        }
        Ok(Self(normalized))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }

    /// An explicitly requested absolute editor target. File services resolve
    /// its canonical identity off-thread before opening or restoring it.
    /// Navigator paths must continue to use `new` and remain workspace-relative.
    pub fn from_absolute_path(path: impl AsRef<Path>) -> Result<Self, IdentityError> {
        let path = path.as_ref();
        if !path.is_absolute() || path.file_name().is_none() {
            return Err(IdentityError::InvalidWorkspaceRelativePath);
        }
        let text = path
            .to_str()
            .ok_or(IdentityError::WorkspaceRelativePathNotUtf8)?;
        if text.len() > 4096 || text.chars().any(char::is_control) {
            return Err(IdentityError::InvalidWorkspaceRelativePath);
        }
        Ok(Self(path.to_path_buf()))
    }
}

impl fmt::Display for WorkspaceFileId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.0.display())
    }
}

impl Serialize for WorkspaceFileId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(
            self.0
                .to_str()
                .expect("WorkspaceFileId construction rejects non-UTF-8 paths"),
        )
    }
}

impl<'de> Deserialize<'de> for WorkspaceFileId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        if Path::new(&value).is_absolute() {
            Self::from_absolute_path(value).map_err(de::Error::custom)
        } else {
            Self::new(value).map_err(de::Error::custom)
        }
    }
}

/// Persistent child identity. Legacy producers have no observation provider or epoch.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AgentIdentity {
    Observed(crate::session::subagents::observation::ObservationIdentity),
    Legacy(LegacyAgentIdentity),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LegacyAgentIdentity {
    owner_session_uuid: String,
    async_id: String,
    child_id: String,
}
impl AgentIdentity {
    pub fn legacy(owner: &SessionId, async_id: String, child_id: String) -> Self {
        Self::Legacy(LegacyAgentIdentity {
            owner_session_uuid: owner.0.clone(),
            async_id,
            child_id,
        })
    }
    pub fn observed(&self) -> Option<&crate::session::subagents::observation::ObservationIdentity> {
        match self {
            Self::Observed(identity) => Some(identity),
            Self::Legacy(_) => None,
        }
    }
    pub fn node_id(&self) -> &str {
        match self {
            Self::Observed(identity) => &identity.node_id,
            Self::Legacy(identity) => &identity.child_id,
        }
    }
    pub fn matches_legacy(&self, owner: &SessionId, run: &str, child: Option<&str>) -> bool {
        matches!(self, Self::Legacy(identity) if identity.owner_session_uuid == owner.0 && identity.async_id == run && Some(identity.child_id.as_str()) == child)
    }
    /// Presentation identity of the child conversation a pane shows. A producer
    /// reconnect rotates the capture node id of one child, so two captures never
    /// justify two panes. Legacy identities keep their exact run/child pair: the
    /// two namespaces have no proven correspondence.
    pub fn same_presentation_child(&self, other: &Self) -> bool {
        match (self.observed(), other.observed()) {
            (Some(left), Some(right)) => left.same_child(right),
            _ => self == other,
        }
    }
}
impl From<crate::session::subagents::observation::ObservationIdentity> for AgentIdentity {
    fn from(identity: crate::session::subagents::observation::ObservationIdentity) -> Self {
        Self::Observed(identity)
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WorkspaceTabKey {
    SubagentsBrowser,
    Session {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
    },
    Subagents {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
    },
    Agent {
        #[serde(rename = "sessionId")]
        session_id: SessionId,
        identity: AgentIdentity,
    },
    File {
        path: WorkspaceFileId,
    },
    Git,
    Browser {
        id: super::BrowserTabId,
    },
    Terminal {
        #[serde(rename = "terminalId")]
        terminal_id: WorkspaceTerminalId,
    },
}

impl WorkspaceTabKey {
    pub fn session(session_id: SessionId) -> Self {
        Self::Session { session_id }
    }

    pub fn subagents(session_id: SessionId) -> Self {
        Self::Subagents { session_id }
    }

    pub fn agent(session_id: SessionId, identity: AgentIdentity) -> Self {
        Self::Agent {
            session_id,
            identity,
        }
    }

    pub fn file(path: WorkspaceFileId) -> Self {
        Self::File { path }
    }

    pub fn terminal(terminal_id: WorkspaceTerminalId) -> Self {
        Self::Terminal { terminal_id }
    }
}

/// A terminal is scoped by its workspace, independently of its PTY process id.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(transparent)]
pub struct WorkspaceTerminalId(String);

impl WorkspaceTerminalId {
    pub fn new() -> Self {
        Self(format!("term-{}", WorkspaceId::new().as_str()))
    }

    pub fn parse(value: impl Into<String>) -> Result<Self, IdentityError> {
        let value = value.into();
        if value.is_empty()
            || value.len() > 128
            || value.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(IdentityError::InvalidTerminalId);
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for WorkspaceTerminalId {
    fn default() -> Self {
        Self::new()
    }
}

impl<'de> Deserialize<'de> for WorkspaceTerminalId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(d)?).map_err(de::Error::custom)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IdentityError {
    WorkspaceRootNotCanonical,
    WorkspaceRootNotUtf8,
    EmptyWorkspaceRelativePath,
    InvalidWorkspaceRelativePath,
    WorkspaceRelativePathNotUtf8,
    InvalidWorkspaceId,
    InvalidTerminalId,
}

impl fmt::Display for IdentityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::WorkspaceRootNotCanonical => "workspace root is not an absolute normalized path",
            Self::WorkspaceRootNotUtf8 => "workspace root is not valid UTF-8",
            Self::EmptyWorkspaceRelativePath => "workspace-relative path is empty",
            Self::InvalidWorkspaceRelativePath => {
                "workspace-relative path contains an absolute or parent component"
            }
            Self::WorkspaceRelativePathNotUtf8 => "workspace-relative path is not valid UTF-8",
            Self::InvalidWorkspaceId => {
                "workspace id is empty, too long, or contains control characters"
            }
            Self::InvalidTerminalId => "terminal id is empty, too long, or contains whitespace",
        })
    }
}

impl std::error::Error for IdentityError {}

fn is_normalized(path: &Path) -> bool {
    path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
        && !path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
}
