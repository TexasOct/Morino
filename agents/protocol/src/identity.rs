//! Who is running, and what opaque handle names a session inside that agent.

use std::{
    fmt,
    path::{Path, PathBuf},
};

use octarium_domain::SessionId;
use serde::{Deserialize, Serialize};

/// Stable selector for one agent implementation.
///
/// Keys are configuration-level identity, not product versions: `pi` stays
/// `pi` across upgrades so remembered preferences and session ownership remain
/// valid.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AgentKey(String);

impl AgentKey {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AgentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Human-visible identity of an installed agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentIdentity {
    pub key: AgentKey,
    /// Product name shown to the user, e.g. in settings and diagnostics.
    pub display_name: String,
    pub version: AgentVersion,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentVersion {
    /// Version of the agent itself, when it reports one.
    pub agent: Option<String>,
    /// Version of the runtime hosting it (a language runtime, a container, an
    /// OS service). `None` for agents without a separable host runtime.
    pub runtime: Option<String>,
    /// Version of an SDK/companion package the adapter loads, when separate
    /// from the agent binary.
    pub sdk: Option<String>,
}

/// Monotonic per-session runtime generation.
///
/// Bind to exactly one start. Envelopes from an older generation are stale and
/// must never be applied to the session's projection.
pub type Generation = u64;

/// Agent-owned identity, separate from the local resource routing key.
/// A locator is required even before its backing transcript is materialized.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub struct NativeSessionIdentity {
    pub session_id: SessionId,
    pub locator: NativeSessionRef,
    pub authority: Option<PathBuf>,
}

impl NativeSessionIdentity {
    pub fn new(session_id: SessionId, locator: NativeSessionRef) -> Self {
        Self {
            session_id,
            locator,
            authority: None,
        }
    }

    pub fn with_authority(mut self, authority: PathBuf) -> Self {
        self.authority = Some(authority);
        self
    }
}

/// How an implementation names a session in its own storage.
///
/// Opaque to the rest of the application. A resuming launch passes a value the
/// agent produced; nothing else may construct meaning from it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NativeSessionRef {
    /// File-backed transcript at a path the implementation owns.
    File { path: PathBuf },
    /// Anything else: a thread id, a server-side handle, a database key.
    Opaque { namespace: String, value: String },
}

impl NativeSessionRef {
    pub fn file(path: impl Into<PathBuf>) -> Self {
        Self::File { path: path.into() }
    }

    pub fn opaque(namespace: impl Into<String>, value: impl Into<String>) -> Self {
        Self::Opaque {
            namespace: namespace.into(),
            value: value.into(),
        }
    }

    pub fn as_file(&self) -> Option<&Path> {
        match self {
            Self::File { path } => Some(path),
            Self::Opaque { .. } => None,
        }
    }
}
