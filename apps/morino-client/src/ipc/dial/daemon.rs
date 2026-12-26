//! Explicit lifetime of a locally launched daemon.
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::ipc::{ClientControl, RemoteError};

/// How long an owned daemon gets to drain after SIGTERM before a hard kill.
const DAEMON_STOP_GRACE: Duration = Duration::from_secs(5);
/// A locally started daemon and the control connection to it.
///
/// Startup is explicit: the caller supplies the binary, socket and isolated
/// data/session roots. Connecting to an already-running daemon uses
/// [`ClientControl::connect_socket`] instead; that path does not open the
/// backend store in this process.
pub struct LocalDaemon {
    control: ClientControl,
    /// `None` when this handle lost the first-start race and connects to the
    /// daemon another caller already owns; dropping it must not kill that one.
    child: Option<Child>,
}

impl LocalDaemon {
    /// Spawn `program` on `socket` with isolated roots and wait until it serves.
    pub fn start(
        program: impl AsRef<Path>,
        socket: impl AsRef<Path>,
        data_dir: impl AsRef<Path>,
        session_dir: Option<&Path>,
        client_name: impl Into<String>,
        client_version: impl Into<String>,
    ) -> Result<Self, RemoteError> {
        Self::start_with_environment(
            program,
            socket,
            data_dir,
            session_dir,
            client_name,
            client_version,
            &[],
        )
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
        let program = program.as_ref();
        let socket = socket.as_ref();
        let data_dir = data_dir.as_ref();
        if let Some(parent) = socket.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                RemoteError::Startup(format!(
                    "creating the socket directory {}: {error}",
                    parent.display()
                ))
            })?;
        }
        let sessions = session_dir
            .map(Path::to_path_buf)
            .unwrap_or_else(|| data_dir.join("sessions"));
        let client_name = client_name.into();
        let client_version = client_version.into();
        let mut command = Command::new(program);
        command
            .arg("--listen")
            .arg(socket)
            .env("MORINO_HOME", data_dir.join("morino-home"))
            .env("MORINO_UI_DATA_DIR", data_dir)
            .env("MORINO_SESSION_DIR", sessions);
        for (name, value) in environment {
            command.env(name, value);
        }
        let mut child = command
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                RemoteError::Startup(format!("running {}: {error}", program.display()))
            })?;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut last_error = None;
        let mut exit_status = None;
        loop {
            if exit_status.is_none()
                && let Some(status) = child.try_wait().map_err(|error| {
                    RemoteError::Startup(format!("checking the daemon process: {error}"))
                })?
            {
                // A concurrent starter owns the store lock and this child
                // exited; the existing daemon may still be publishing its
                // socket, so keep reconnecting until the deadline.
                exit_status = Some(status);
            }
            if socket.exists() {
                match ClientControl::connect_socket(
                    socket,
                    client_name.clone(),
                    client_version.clone(),
                ) {
                    Ok(control) => {
                        let child = exit_status.is_none().then_some(child);
                        return Ok(Self { control, child });
                    }
                    Err(error) => last_error = Some(error),
                }
            }
            if Instant::now() >= deadline {
                if exit_status.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Err(RemoteError::Startup(format!(
                    "{} did not listen on {} within 10s{}{}",
                    program.display(),
                    socket.display(),
                    exit_status
                        .map(|status| format!("; the started process exited with {status}"))
                        .unwrap_or_default(),
                    last_error
                        .map(|error| format!(": {error}"))
                        .unwrap_or_default()
                )));
            }
            thread::sleep(Duration::from_millis(25));
        }
    }

    pub fn control(&self) -> &ClientControl {
        &self.control
    }

    /// The spawned daemon process id, or `None` when this handle lost the
    /// first-start race and does not own the daemon process.
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// Stop a daemon this handle owns with a graceful signal and a bounded
    /// drain. If the daemon does not exit within the grace period, fall back to
    /// a hard kill. A handle that lost the spawn race has no child and is a
    /// no-op: it never stops another process's daemon.
    pub fn shutdown(mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        // SIGTERM lets the daemon stop its listener, drain admitted work, and
        // release the store lock. SIGKILL is only the bounded fallback.
        unsafe {
            libc::kill(child.id() as i32, libc::SIGTERM);
        }
        let deadline = Instant::now() + DAEMON_STOP_GRACE;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(25));
                }
                Ok(None) => break,
                Err(_) => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for LocalDaemon {
    fn drop(&mut self) {
        // Dropping a client handle disconnects; it does not own daemon
        // lifetime. Keep the daemon running so other clients and daemon-owned
        // execution survive. Reap it in a detached thread when it eventually
        // exits instead of leaving a zombie for as long as this process lives.
        if let Some(mut child) = self.child.take() {
            let _ = thread::Builder::new()
                .name("morino-daemon-reaper".to_owned())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
    }
}
