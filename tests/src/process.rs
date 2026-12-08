//! RAII owners for the processes a service case starts.

use std::{ops::Deref, path::Path};

use octarium_client::{LocalDaemon, RemoteError};

/// A daemon started by a case.
///
/// [`LocalDaemon`] keeps its process alive on `Drop` on purpose: a product
/// client handle never owns a daemon another window may still use. A case does
/// own the daemon it started, so this guard stops it on unwind too.
pub struct SpawnedDaemon(Option<LocalDaemon>);

impl SpawnedDaemon {
    /// Start a daemon with isolated roots and wait until it serves.
    pub fn start(
        program: impl AsRef<Path>,
        socket: impl AsRef<Path>,
        data_dir: impl AsRef<Path>,
        session_dir: Option<&Path>,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Result<Self, RemoteError> {
        LocalDaemon::start(
            program,
            socket,
            data_dir,
            session_dir,
            client_name,
            client_version,
        )
        .map(Self::from_local)
    }

    /// Same as [`Self::start`] with extra environment variables for the daemon.
    pub fn start_with_environment(
        program: impl AsRef<Path>,
        socket: impl AsRef<Path>,
        data_dir: impl AsRef<Path>,
        session_dir: Option<&Path>,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
        environment: &[(&str, &str)],
    ) -> Result<Self, RemoteError> {
        LocalDaemon::start_with_environment(
            program,
            socket,
            data_dir,
            session_dir,
            client_name,
            client_version,
            environment,
        )
        .map(Self::from_local)
    }

    /// Take ownership of an already started daemon.
    pub fn from_local(daemon: LocalDaemon) -> Self {
        Self(Some(daemon))
    }

    /// Stop the owned daemon now; dropping the guard afterwards is a no-op.
    pub fn shutdown(mut self) {
        self.stop();
    }

    /// Stop the current daemon and own the replacement `start` returns.
    pub fn restart(&mut self, start: impl FnOnce() -> LocalDaemon) {
        self.stop();
        self.0 = Some(start());
    }

    /// Stop the owned daemon now and keep the guard for a later restart.
    pub fn stop(&mut self) {
        if let Some(daemon) = self.0.take() {
            daemon.shutdown();
        }
    }
}

impl Deref for SpawnedDaemon {
    type Target = LocalDaemon;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("daemon already stopped")
    }
}

impl Drop for SpawnedDaemon {
    fn drop(&mut self) {
        self.stop();
    }
}
