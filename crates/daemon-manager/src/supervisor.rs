//! One supervisor per deployment. Only owned Child handles authorize process
//! control. PID records are diagnostics, never stop/kill authority.
use std::{
    collections::VecDeque,
    fs,
    io::{self, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::UnixListener,
    },
    path::Path,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    local::{self, Config},
    model::{FailureKind, ManagementError, ManagementSnapshot, RuntimeState},
};
use octarium_paths::private::{DeploymentLock, ensure_private_directory};

const MAX_STARTS: usize = 3;
const RESTART_WINDOW: Duration = Duration::from_secs(60);
const STDERR_LIMIT: usize = 8192;

struct Worker {
    child: Child,
    stderr: Arc<Mutex<VecDeque<u8>>>,
    drained: std::sync::mpsc::Receiver<()>,
}
struct Supervisor {
    worker: Option<Worker>,
    snapshot: ManagementSnapshot,
    attempts: VecDeque<u64>,
    config: Config,
    directory: std::path::PathBuf,
}
impl Supervisor {
    fn publish(&mut self, runtime: RuntimeState, detail: Option<String>) -> io::Result<()> {
        self.snapshot = ManagementSnapshot::new(
            runtime,
            self.snapshot.revision() + 1,
            self.snapshot.starts(),
            detail,
        );
        local::write_json(&self.directory.join("status.json"), &self.snapshot)
    }
    fn reconcile(&mut self) -> io::Result<()> {
        if let Some(worker) = &mut self.worker
            && let Some(status) = worker.child.try_wait()?
        {
            let _ = worker.drained.recv_timeout(Duration::from_millis(100));
            let stderr = worker
                .stderr
                .lock()
                .map_err(|_| io::Error::other("stderr state poisoned"))?
                .iter()
                .copied()
                .collect::<Vec<_>>();
            self.worker = None;
            self.publish(
                RuntimeState::Failed,
                Some(format!(
                    "owned worker exited {status}; stderr tail: {}",
                    String::from_utf8_lossy(&stderr)
                )),
            )?;
        }
        Ok(())
    }
    /// Ends the worker and records it, for the app's full quit.
    ///
    /// The worker is killed rather than asked to drain: the quit that asks for
    /// this has already told the user that the terminals it runs end with it.
    fn stop(&mut self) -> io::Result<()> {
        if let Some(mut worker) = self.worker.take() {
            let _ = worker.child.kill();
            let _ = worker.child.wait();
            let _ = worker.drained.recv_timeout(Duration::from_millis(100));
        }
        self.publish(RuntimeState::Stopped, Some("stopped by the app".into()))
    }
    fn ensure(&mut self) -> io::Result<()> {
        self.reconcile()?;
        if self.worker.is_some() {
            return Ok(());
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs();
        while self
            .attempts
            .front()
            .is_some_and(|time| now.saturating_sub(*time) > RESTART_WINDOW.as_secs())
        {
            self.attempts.pop_front();
        }
        // The budget is a sliding window, not a permanent verdict: once every
        // recorded start has aged out, one more attempt is allowed. Without a
        // release, one failed start — an uninstalled or relocated bundle, a
        // killed daemon — would block every later launch of every later
        // version, with no in-product way back.
        let blocked = self.attempts.len() >= MAX_STARTS;
        // Never adopt or signal an orphan/external process. The actual daemon
        // store lock arbitrates the remaining bind/start race.
        match std::os::unix::net::UnixStream::connect(&self.config.socket) {
            Ok(_) => {
                // The verdict belongs to the budget, not to whatever answers on
                // the endpoint: a foreign daemon must not clear it either.
                if blocked {
                    return Ok(());
                }
                return self.publish(
                    RuntimeState::Unknown,
                    Some("endpoint already exists; process remains externally owned".into()),
                );
            }
            Err(error) if local::absent(&error) => {}
            Err(error) => return Err(error),
        }
        if blocked {
            return self.publish(
                RuntimeState::CrashLoop,
                Some("three starts failed within 60s; automatic startup is blocked".into()),
            );
        }
        if self.snapshot.runtime() == RuntimeState::CrashLoop {
            self.publish(
                RuntimeState::Stopped,
                Some("restart budget restored; the next start is allowed".into()),
            )?;
        }
        self.attempts.push_back(now);
        // Durable before spawn, so a supervisor crash cannot reset the budget.
        local::write_json(&self.directory.join("restart-window.json"), &self.attempts)?;
        self.snapshot = ManagementSnapshot::new(
            RuntimeState::Starting,
            self.snapshot.revision() + 1,
            self.snapshot.starts() + 1,
            None,
        );
        local::write_json(&self.directory.join("status.json"), &self.snapshot)?;
        let launch = &self.config.launch;
        let result = Command::new(launch.daemon())
            .arg("--listen")
            .arg(&self.config.socket)
            .env_clear()
            .envs(launch.environment())
            .env("OCTARIUM_UI_DATA_DIR", launch.data())
            .env("OCTARIUM_SESSION_DIR", launch.sessions())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match result {
            Ok(child) => child,
            Err(error) => {
                return self.publish(
                    RuntimeState::Failed,
                    Some(format!("could not start worker: {error}")),
                );
            }
        };
        let stderr = Arc::new(Mutex::new(VecDeque::with_capacity(STDERR_LIMIT)));
        let (drained_tx, drained) = std::sync::mpsc::channel();
        if let Some(mut pipe) = child.stderr.take() {
            let tail = stderr.clone();
            thread::spawn(move || {
                let mut bytes = [0u8; 1024];
                loop {
                    match pipe.read(&mut bytes) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => {
                            let Ok(mut buffer) = tail.lock() else { break };
                            for byte in &bytes[..count] {
                                if buffer.len() == STDERR_LIMIT {
                                    buffer.pop_front();
                                }
                                buffer.push_back(*byte);
                            }
                        }
                    }
                }
                let _ = drained_tx.send(());
            });
        }
        self.worker = Some(Worker {
            child,
            stderr,
            drained,
        });
        self.publish(RuntimeState::Running, None)
    }
}

/// Host entrypoint, deliberately independent of business wire/schema. Local
/// owner-only files and socket authorize same-user lifecycle inspection/start.
/// This does not install a login service or promise logout/reboot persistence.
///
/// Everything the supervisor needs arrives from the caller that spawned it: the
/// private directory and the business endpoint on the command line, the storage
/// roots and search path in the environment. Nothing is read back from a
/// persisted document, so the same user tree keeps working on another host.
pub fn serve_local(directory: &Path, socket: &Path) -> Result<(), ManagementError> {
    step(
        "directory",
        ensure_private_directory(directory).map_err(Into::into),
    )?;
    let _lock = step(
        "lock",
        DeploymentLock::acquire(&directory.join("supervisor.lock")).map_err(Into::into),
    )?;
    let config = Config {
        socket: socket.to_path_buf(),
        launch: local::runtime_launch(),
    };
    let path = directory.join("control.sock");
    if let Ok(metadata) = fs::symlink_metadata(&path) {
        // Do not remove arbitrary files, symlinks, live sockets or another UID.
        // SAFETY: geteuid has no arguments or side effects.
        if !metadata.file_type().is_socket() || metadata.uid() != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unsafe management endpoint",
            )
            .into());
        }
        match std::os::unix::net::UnixStream::connect(&path) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "management endpoint is live",
                )
                .into());
            }
            Err(e) if local::absent(&e) => {
                step("endpoint", fs::remove_file(&path).map_err(Into::into))?
            }
            Err(e) => return Err(step("endpoint", Err::<(), _>(e.into())).unwrap_err()),
        }
    }
    let listener = step("endpoint", UnixListener::bind(&path).map_err(Into::into))?;
    step(
        "endpoint",
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(Into::into),
    )?;
    step(
        "endpoint",
        listener.set_nonblocking(true).map_err(Into::into),
    )?;
    let old = match local::read_json::<ManagementSnapshot>(&directory.join("status.json")) {
        Ok(value) => value,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            ManagementSnapshot::new(RuntimeState::Stopped, 0, 0, None)
        }
        Err(e) => return Err(step("status", Err::<(), _>(e.into())).unwrap_err()),
    };
    let attempts = match local::read_json::<VecDeque<u64>>(&directory.join("restart-window.json")) {
        Ok(attempts) if attempts.len() <= MAX_STARTS => attempts,
        Ok(_) => return Err(io::Error::other("invalid persisted restart window").into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => VecDeque::new(),
        Err(error) => return Err(step("budget", Err::<(), _>(error.into())).unwrap_err()),
    };
    let mut supervisor = Supervisor {
        worker: None,
        snapshot: old,
        attempts,
        config,
        directory: directory.to_owned(),
    };
    loop {
        step("reconcile", supervisor.reconcile().map_err(Into::into))?;
        match listener.accept() {
            Ok((mut stream, _)) => {
                // BSD accepts may inherit the listener's nonblocking flag.
                step("accept", stream.set_nonblocking(false).map_err(Into::into))?;
                step(
                    "accept",
                    stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .map_err(Into::into),
                )?;
                step(
                    "accept",
                    stream
                        .set_write_timeout(Some(Duration::from_secs(1)))
                        .map_err(Into::into),
                )?;
                let mut bytes = Vec::new();
                if Read::by_ref(&mut stream)
                    .take(33)
                    .read_to_end(&mut bytes)
                    .is_ok()
                {
                    // Version mismatch/unknown requests cannot mutate lifecycle
                    // state or clear a persisted crash-loop guard.
                    if bytes.as_slice() == b"v1 stop" {
                        // A full quit from the app: end the worker, record it and
                        // leave. The reply is a courtesy; the caller has quit.
                        step("stop", supervisor.stop().map_err(Into::into))?;
                        if let Ok(reply) = serde_json::to_vec(&supervisor.snapshot) {
                            let _ = stream.write_all(&reply);
                        }
                        return Ok(());
                    }
                    let result = match bytes.as_slice() {
                        b"v1 observe" => Ok(()),
                        b"v1 ensure" => supervisor.ensure(),
                        _ => continue,
                    };
                    if let Err(error) = result {
                        // I/O failures cannot clear the explicit recovery gate.
                        let runtime = if supervisor.snapshot.runtime() == RuntimeState::CrashLoop {
                            RuntimeState::CrashLoop
                        } else {
                            RuntimeState::Failed
                        };
                        supervisor
                            .publish(runtime, Some(error.to_string()))
                            .map_err(|e| {
                                ManagementError::new(FailureKind::Io, "publish", e.to_string())
                            })?;
                    }
                    if let Ok(reply) = serde_json::to_vec(&supervisor.snapshot) {
                        let _ = stream.write_all(&reply);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20))
            }
            Err(e) => return Err(step("accept", Err::<(), _>(e.into())).unwrap_err()),
        }
    }
}

/// Names the step a failure came from: the supervisor's stderr and the app's
/// tray report it instead of an unattributed I/O error.
fn step<T>(stage: &'static str, result: Result<T, ManagementError>) -> Result<T, ManagementError> {
    result.map_err(|error| ManagementError::new(error.kind(), stage, error.detail().to_owned()))
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        os::unix::net::UnixListener,
        path::Path,
        time::{SystemTime, UNIX_EPOCH},
    };

    use crate::model::{LocalLaunch, ManagementSnapshot, RuntimeState};

    use super::{Config, Supervisor};

    fn supervisor(
        directory: &Path,
        snapshot: ManagementSnapshot,
        attempts: VecDeque<u64>,
    ) -> Supervisor {
        Supervisor {
            worker: None,
            snapshot,
            attempts,
            config: Config {
                socket: directory.join("business.sock"),
                launch: LocalLaunch::new("/missing", "/missing", directory, directory),
            },
            directory: directory.to_owned(),
        }
    }

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    #[test]
    fn an_external_endpoint_is_never_adopted_and_never_clears_a_live_budget() {
        let directory = tempfile::tempdir().unwrap();
        let _external = UnixListener::bind(directory.path().join("business.sock")).unwrap();
        let stamp = now();
        let mut supervisor = supervisor(
            directory.path(),
            ManagementSnapshot::new(RuntimeState::CrashLoop, 4, 3, None),
            VecDeque::from([stamp, stamp, stamp]),
        );
        supervisor.ensure().unwrap();
        assert_eq!(supervisor.snapshot.runtime(), RuntimeState::CrashLoop);
        assert_eq!(supervisor.snapshot.starts(), 3);
    }

    #[test]
    fn an_expired_budget_allows_one_more_start() {
        let directory = tempfile::tempdir().unwrap();
        // Three failures long ago: the persisted verdict must not outlive the window
        // it describes, or a single bad launch would block every later version.
        let mut supervisor = supervisor(
            directory.path(),
            ManagementSnapshot::new(RuntimeState::CrashLoop, 4, 3, None),
            VecDeque::from([0, 0, 0]),
        );
        supervisor.ensure().unwrap();
        assert_eq!(supervisor.snapshot.starts(), 4);
        assert_eq!(
            supervisor.snapshot.runtime(),
            RuntimeState::Failed,
            "the one allowed attempt reports why it failed"
        );
    }
}
