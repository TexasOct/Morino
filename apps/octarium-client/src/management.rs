//! The client's one seam onto local daemon management.
//!
//! Every desktop build reuses `octarium-daemon-manager`: it may start, bind and
//! stop the daemon bundled beside the client. A mobile client never does — it
//! only ever attaches to an endpoint someone else runs — so
//! `target_os = "ios"`/`"android"` builds exclude that crate entirely and keep
//! only the attach-only value types the connection and registration code
//! already names. Nothing here can start or stop a process.

#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use octarium_daemon_manager::{
    Connector, DaemonManager, FailureKind, LocalLaunch, LocalProfile, ManagementError,
    bundled_daemon, bundled_supervisor,
};

#[cfg(all(
    not(any(target_os = "ios", target_os = "android")),
    feature = "service-tests"
))]
pub use octarium_daemon_manager::ensure_private_directory;

#[cfg(target_os = "macos")]
pub use octarium_daemon_manager::shutdown_local;

#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use attach_only::{FailureKind, LocalProfile, ManagementError};

#[cfg(any(target_os = "ios", target_os = "android"))]
mod attach_only {
    use std::{
        fmt,
        path::{Path, PathBuf},
        time::Duration,
    };

    /// Why an endpoint could not be reached or trusted.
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

    /// The failure of one management step, with the stage that reported it.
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

    /// An endpoint this build may attach to. It owns no process: there is no
    /// launch context, no companion executable and no timeout to start one.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct LocalProfile {
        socket: PathBuf,
        timeout: Duration,
        expected_backend: Option<String>,
    }

    impl LocalProfile {
        pub fn attach(socket: impl Into<PathBuf>) -> Self {
            Self {
                socket: socket.into(),
                timeout: Duration::from_secs(15),
                expected_backend: None,
            }
        }
        pub fn with_timeout(mut self, timeout: Duration) -> Self {
            self.timeout = timeout;
            self
        }
        /// Pin every new lane before publishing any business authority.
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
        pub fn timeout(&self) -> Duration {
            self.timeout
        }
    }
}
