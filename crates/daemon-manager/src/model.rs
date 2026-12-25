use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum FailureKind {
    Unavailable,
    Denied,
    WrongBackend,
    Incompatible,
    Startup,
    InvalidState,
    Unsupported,
    Io,
}
#[derive(Clone, Debug)]
pub struct ManagementError {
    kind: FailureKind,
    stage: &'static str,
    detail: String,
}
impl ManagementError {
    pub fn new(kind: FailureKind, stage: &'static str, detail: impl Into<String>) -> Self {
        Self {
            kind,
            stage,
            detail: detail.into(),
        }
    }
    pub fn kind(&self) -> FailureKind {
        self.kind
    }
    pub fn stage(&self) -> &str {
        self.stage
    }
    pub fn detail(&self) -> &str {
        &self.detail
    }
}
impl fmt::Display for ManagementError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "daemon management {}: {}", self.stage, self.detail)
    }
}
impl std::error::Error for ManagementError {}
impl From<std::io::Error> for ManagementError {
    fn from(error: std::io::Error) -> Self {
        Self::new(FailureKind::Io, "local", error.to_string())
    }
}

/// A local deployment's identity, plus the runtime context of the installation
/// that is asking for it.
///
/// Only the identity — endpoint, data root and session root — belongs to the
/// deployment. Companion executables ship inside the installation that runs
/// them, and the launch environment belongs to the process doing the launching,
/// so a launch is never persisted: there is no file a user or an upgrade can put
/// a stale path or a stripped `PATH` into.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalLaunch {
    daemon: PathBuf,
    supervisor: PathBuf,
    data: PathBuf,
    sessions: PathBuf,
    state_dir: Option<PathBuf>,
    layout_root: Option<PathBuf>,
    environment: BTreeMap<String, String>,
}
impl LocalLaunch {
    pub fn new(
        daemon: impl Into<PathBuf>,
        supervisor: impl Into<PathBuf>,
        data: impl Into<PathBuf>,
        sessions: impl Into<PathBuf>,
    ) -> Self {
        Self {
            daemon: daemon.into(),
            supervisor: supervisor.into(),
            data: data.into(),
            sessions: sessions.into(),
            state_dir: None,
            layout_root: None,
            environment: BTreeMap::new(),
        }
    }
    /// Capture only runtime configuration, never credential environment values.
    /// Native agents keep their own auth stores. Explicit fixture configuration
    /// may be supplied separately with `with_environment`.
    pub fn capture_environment(mut self) -> Self {
        self.environment = captured();
        self
    }
    /// Replace the inherited `PATH` with the one the installation discovered.
    pub fn with_path(mut self, path: impl Into<OsString>) -> Self {
        if let Ok(path) = path.into().into_string() {
            self.environment.insert("PATH".into(), path);
        }
        self
    }
    pub fn with_environment(mut self, environment: BTreeMap<String, String>) -> Self {
        self.environment = environment;
        self
    }
    pub fn daemon(&self) -> &Path {
        &self.daemon
    }
    pub fn supervisor(&self) -> &Path {
        &self.supervisor
    }
    pub fn data(&self) -> &Path {
        &self.data
    }
    pub fn sessions(&self) -> &Path {
        &self.sessions
    }
    /// Runtime deployment directory owned by the supervisor. When omitted,
    /// isolated fixtures keep the legacy `<data>/manager/local` location.
    pub fn with_state_dir(mut self, directory: impl Into<PathBuf>) -> Self {
        self.state_dir = Some(directory.into());
        self
    }
    /// Explicit layout root shared with the spawned daemon; when omitted the
    /// daemon derives its root from `HOME` and any legacy overrides.
    pub fn with_layout_root(mut self, directory: impl Into<PathBuf>) -> Self {
        self.layout_root = Some(directory.into());
        self
    }
    pub(crate) fn layout_root(&self) -> Option<&Path> {
        self.layout_root.as_deref()
    }
    pub(crate) fn environment(&self) -> &BTreeMap<String, String> {
        &self.environment
    }
}
/// The launch environment a locally spawned supervisor and daemon inherit.
///
/// `morino-bootstrap` owns both the inherited-variable allowlist and the
/// dynamic `PATH` discovery, so a packaged client and its services agree on
/// where registries are looked up.
fn captured() -> BTreeMap<String, String> {
    morino_bootstrap::launch_environment()
}
#[derive(Clone, Debug)]
pub struct LocalProfile {
    socket: PathBuf,
    launch: Option<LocalLaunch>,
    timeout: Duration,
    expected_backend: Option<String>,
}
impl LocalProfile {
    pub fn attach(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            launch: None,
            timeout: Duration::from_secs(15),
            expected_backend: None,
        }
    }
    pub fn managed(socket: impl Into<PathBuf>, launch: LocalLaunch) -> Self {
        Self {
            socket: socket.into(),
            launch: Some(launch),
            timeout: Duration::from_secs(15),
            expected_backend: None,
        }
    }
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
    /// Pin every new lane before publishing any business authority. This does
    /// not add process-management rights to an attach-only registration.
    pub fn with_expected_backend(mut self, backend: impl Into<String>) -> Self {
        self.expected_backend = Some(backend.into());
        self
    }
    pub fn expected_backend(&self) -> Option<&str> {
        self.expected_backend.as_deref()
    }
    pub fn socket(&self) -> &Path {
        &self.socket
    }
    pub fn launch(&self) -> Option<&LocalLaunch> {
        self.launch.as_ref()
    }
    pub fn timeout(&self) -> Duration {
        self.timeout
    }
    pub(crate) fn directory(&self) -> Result<PathBuf, ManagementError> {
        self.launch
            .as_ref()
            .map(|l| {
                l.state_dir
                    .clone()
                    .unwrap_or_else(|| l.data.join("manager/local"))
            })
            .ok_or_else(|| {
                ManagementError::new(
                    FailureKind::Denied,
                    "profile",
                    "attach-only profile has no management directory",
                )
            })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum RuntimeState {
    Unknown,
    Stopped,
    Starting,
    Running,
    Failed,
    CrashLoop,
}
/// Running means the supervisor owns a live process, NOT authenticated business
/// readiness. Only Connector success publishes a usable business connection.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManagementSnapshot {
    runtime: RuntimeState,
    revision: u64,
    starts: u32,
    detail: Option<String>,
}
impl ManagementSnapshot {
    pub(crate) fn new(
        runtime: RuntimeState,
        revision: u64,
        starts: u32,
        detail: Option<String>,
    ) -> Self {
        Self {
            runtime,
            revision,
            starts,
            detail,
        }
    }
    pub fn runtime(&self) -> RuntimeState {
        self.runtime
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn starts(&self) -> u32 {
        self.starts
    }
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ChangeIntent {
    Start,
    Stop,
    Update,
    Rollback,
}
pub struct ChangePlan {
    intent: ChangeIntent,
    blocked: Option<String>,
}
impl ChangePlan {
    pub(crate) fn new(intent: ChangeIntent, blocked: Option<&str>) -> Self {
        Self {
            intent,
            blocked: blocked.map(str::to_owned),
        }
    }
    pub fn intent(&self) -> ChangeIntent {
        self.intent
    }
    pub fn blocked_reason(&self) -> Option<&str> {
        self.blocked.as_deref()
    }
}
