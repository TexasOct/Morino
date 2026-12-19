//! Generic lifecycle types and configuration for supervising a worker process.
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fmt,
    path::PathBuf,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::CONTAINER_SOCKET_ENV;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum WorkerState {
    Unknown,
    Stopped,
    Starting,
    Running,
    Failed,
    CrashLoop,
}

/// Persisted and wire-encoded supervisor status snapshot.
///
/// Field names (`runtime`, `revision`, `starts`, `detail`) stay frozen for
/// compatibility with existing `v1` control-socket clients and `status.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SupervisorSnapshot {
    runtime: WorkerState,
    revision: u64,
    starts: u32,
    detail: Option<String>,
}

impl SupervisorSnapshot {
    pub fn new(runtime: WorkerState, revision: u64, starts: u32, detail: Option<String>) -> Self {
        Self {
            runtime,
            revision,
            starts,
            detail,
        }
    }

    pub fn runtime(&self) -> WorkerState {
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
pub enum ErrorKind {
    Unavailable,
    InvalidState,
    Unsupported,
    Startup,
    Io,
}

#[derive(Clone, Debug)]
pub struct ControlError {
    kind: ErrorKind,
    stage: &'static str,
    detail: String,
}

impl ControlError {
    pub fn new(kind: ErrorKind, stage: &'static str, detail: impl Into<String>) -> Self {
        Self {
            kind,
            stage,
            detail: detail.into(),
        }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn stage(&self) -> &str {
        self.stage
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }
}

impl fmt::Display for ControlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "supervisor {}: {}", self.stage, self.detail)
    }
}

impl std::error::Error for ControlError {}

impl From<std::io::Error> for ControlError {
    fn from(error: std::io::Error) -> Self {
        Self::new(ErrorKind::Io, "local", error.to_string())
    }
}

/// How the supervised worker's environment is constructed on spawn.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnvMode {
    /// Inherit the supervisor's current environment verbatim.
    Inherit,
    /// Clear the environment and apply only the supplied variables.
    Clear(BTreeMap<String, String>),
}

/// Describes the single primary worker executable managed by the supervisor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkerSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env_mode: EnvMode,
    /// Optional Unix socket path probed before spawning to avoid adopting or
    /// clobbering an externally owned process already bound to the endpoint.
    pub endpoint: Option<PathBuf>,
    /// Environment variable name set to `<state_dir>/container.sock` on spawn.
    pub container_socket_env: String,
}

impl WorkerSpec {
    pub fn new(program: impl Into<PathBuf>, args: Vec<OsString>) -> Self {
        Self {
            program: program.into(),
            args,
            env_mode: EnvMode::Inherit,
            endpoint: None,
            container_socket_env: CONTAINER_SOCKET_ENV.to_owned(),
        }
    }

    pub fn with_env_mode(mut self, env_mode: EnvMode) -> Self {
        self.env_mode = env_mode;
        self
    }

    pub fn with_endpoint(mut self, endpoint: Option<PathBuf>) -> Self {
        self.endpoint = endpoint;
        self
    }

    pub fn with_container_socket_env(mut self, name: impl Into<String>) -> Self {
        self.container_socket_env = name.into();
        self
    }
}

/// Runtime parameters for a single supervisor instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SupervisorConfig {
    pub state_dir: PathBuf,
    pub worker: WorkerSpec,
    pub autostart: bool,
    pub max_restarts: usize,
    pub restart_window: Duration,
    pub reload_grace: Duration,
    pub stop_grace: Duration,
    pub autostart_backoff: Duration,
}

impl SupervisorConfig {
    pub fn new(state_dir: impl Into<PathBuf>, worker: WorkerSpec) -> Self {
        Self {
            state_dir: state_dir.into(),
            worker,
            autostart: false,
            max_restarts: 3,
            restart_window: Duration::from_secs(60),
            reload_grace: Duration::from_secs(10),
            stop_grace: Duration::from_secs(5),
            autostart_backoff: Duration::from_secs(1),
        }
    }

    pub fn with_autostart(mut self, autostart: bool) -> Self {
        self.autostart = autostart;
        self
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    fn collect_rs(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect_rs(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    #[test]
    fn infra_crate_contains_no_product_identifiers() {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect_rs(&src, &mut files);
        assert!(!files.is_empty());
        let forbidden = [
            concat!("octar", "ium"),
            concat!("MOR", "INO_"),
        ];
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            let haystack = text.split("#[cfg(test)]").next().unwrap_or(&text);
            for token in forbidden {
                assert!(
                    !haystack.contains(token),
                    "{} must stay product-agnostic (found {token})",
                    file.display()
                );
            }
        }
    }
}
