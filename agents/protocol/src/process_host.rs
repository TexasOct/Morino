//! Agent-neutral hosted stdio process contract.
//!
//! Lets concrete agent adapters optionally delegate child process custody to
//! an external process container without depending on any supervisor crate or
//! protocol. Adapters always retain their direct local-spawn fallback.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Current schema version for [`AgentHandoffMeta`].
pub const AGENT_HANDOFF_SCHEMA: u32 = 1;

/// Lookup key used by a newly started backend to adopt a live hosted agent.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AdoptionKey {
    pub agent_key: String,
    pub workspace: PathBuf,
    pub native_session_id: String,
}

/// Compact metadata persisted alongside a hosted stdio process checkpoint.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentHandoffMeta {
    pub schema: u32,
    pub agent_key: String,
    pub session_id: String,
    pub workspace: PathBuf,
    pub native_session_id: String,
    #[serde(default)]
    pub agent_state: Value,
}

/// Specification for launching a piped-stdio child process in a [`ProcessHost`].
#[derive(Clone, Debug)]
pub struct PipesSpawnSpec {
    pub id: String,
    pub label: String,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub meta: AgentHandoffMeta,
}

/// Control handle for one live hosted child process.
pub trait HostedProcess: Send + Sync {
    fn id(&self) -> &str;
    fn pid(&self) -> u32;
    /// True once a planned handoff has frozen this handle; callers must unwind
    /// without killing the child or sending protocol cancel frames.
    fn is_handoff(&self) -> bool;
    /// Returns `Some(code)` once the physical process has exited or detached
    /// for handoff.
    fn try_exit_code(&self) -> Option<Option<i32>>;
    /// Replaces the in-memory checkpoint metadata committed on handoff.
    fn update_meta(&self, meta: AgentHandoffMeta);
    /// Closes the physical process unless a planned handoff is active.
    fn close(&self, graceful_ms: u64) -> Option<i32>;
}

/// Owned stdio pipe descriptors paired with their [`HostedProcess`] handle.
#[cfg(unix)]
pub struct HostedStdio {
    pub stdin: std::os::fd::OwnedFd,
    pub stdout: std::os::fd::OwnedFd,
    pub stderr: std::os::fd::OwnedFd,
    pub process: Box<dyn HostedProcess>,
}

/// A live hosted stdio process adopted across a planned backend reload.
#[cfg(unix)]
pub struct AdoptedPipes {
    pub stdio: HostedStdio,
    pub meta: AgentHandoffMeta,
}

/// Backend-supplied process container seam consumed by agent adapters.
pub trait ProcessHost: Send + Sync {
    #[cfg(unix)]
    fn spawn_pipes(&self, spec: PipesSpawnSpec) -> Result<HostedStdio, String>;
    #[cfg(unix)]
    fn adopt_pipes(&self, key: &AdoptionKey) -> Result<Option<AdoptedPipes>, String>;
    /// Freezes all active handles, checkpoints their metadata, and detaches
    /// without terminating the underlying child processes.
    fn begin_handoff(&self);
}
