//! RAII owner for a daemon a test spawns.
//!
//! [`LocalDaemon`]'s `Drop` keeps the daemon running on purpose: a client
//! handle never owns daemon lifetime. A test that binds the bare handle
//! therefore leaks a process whenever it panics, returns early or is killed
//! on timeout. Holding it in a [`TestDaemon`] stops it on unwind as well;
//! tests that stop a daemon mid-run call [`TestDaemon::shutdown`].

use std::{ops::Deref, path::Path};

use crate::{LocalDaemon, ipc::RemoteError};

pub(crate) struct TestDaemon(Option<LocalDaemon>);

impl TestDaemon {
    /// Start a daemon with isolated roots, exactly as
    /// [`LocalDaemon::start_with_environment`] does, but owned by a guard.
    pub(crate) fn start_with_environment(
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
        .map(|daemon| Self(Some(daemon)))
    }

    /// Stop the owned daemon now; dropping the guard afterwards is a no-op.
    pub(crate) fn shutdown(mut self) {
        if let Some(daemon) = self.0.take() {
            daemon.shutdown();
        }
    }
}

impl Deref for TestDaemon {
    type Target = LocalDaemon;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("daemon already stopped")
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        if let Some(daemon) = self.0.take() {
            daemon.shutdown();
        }
    }
}
