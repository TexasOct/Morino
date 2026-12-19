use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        net::UnixStream,
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde::{Serialize, de::DeserializeOwned};

use crate::model::{
    FailureKind, LocalLaunch, LocalProfile, ManagementError, ManagementSnapshot, RuntimeState,
};
use octarium_paths::private::{DeploymentLock, ensure_private_directory, validate_file};

/// Companion executables ship beside the client that runs them.
pub(crate) const DAEMON: &str = "morino-daemon";
pub(crate) const SUPERVISOR: &str = "morino-supervisor";

/// Resolve a bundled companion relative to the running executable.
///
/// Production layouts keep all three binaries in one directory
/// (`Morino.app/Contents/MacOS` on macOS, `usr/lib/morino-ui` on Linux), so
/// the bundle is the only authority: no environment variable and no file in the
/// user's home may redirect which daemon this client starts.
pub(crate) fn companion(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|executable| executable.parent().map(|dir| dir.join(name)))
        .unwrap_or_else(|| PathBuf::from(name))
}

pub(crate) fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<T> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    validate_file(&file.metadata()?)?;
    let mut bytes = Vec::new();
    file.take(65537).read_to_end(&mut bytes)?;
    if bytes.len() > 65536 {
        return Err(io::Error::other("management document exceeds 64 KiB"));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}
pub(crate) fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if bytes.len() > 65536 {
        return Err(io::Error::other("management document exceeds 64 KiB"));
    }
    let temp = path.with_extension(format!(
        "{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        File::open(path.parent().unwrap())?.sync_all()
    })();
    let _ = fs::remove_file(temp);
    result
}

/// What one launch needs, assembled in memory: the endpoint plus the storage
/// roots and executables of the installation that is running. Nothing here is
/// persisted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Config {
    pub socket: PathBuf,
    pub launch: LocalLaunch,
}
pub(crate) fn config(profile: &LocalProfile) -> Result<Config, ManagementError> {
    let launch = profile
        .launch()
        .ok_or_else(|| {
            ManagementError::new(
                FailureKind::Denied,
                "profile",
                "external profile cannot start a process",
            )
        })?
        .clone();
    if [
        &launch.data(),
        &launch.sessions(),
        &launch.daemon(),
        &launch.supervisor(),
        &profile.socket(),
    ]
    .iter()
    .any(|p| !p.is_absolute())
    {
        return Err(ManagementError::new(
            FailureKind::InvalidState,
            "profile",
            "managed paths must be absolute",
        ));
    }
    Ok(Config {
        socket: profile.socket().to_owned(),
        launch,
    })
}
pub(crate) fn rpc(profile: &LocalProfile, request: &str) -> Result<ManagementSnapshot, ManagementError> {
    let directory = profile.directory()?;
    let result = match request {
        "observe" => process_supervisor::control::observe(&directory),
        "ensure" => process_supervisor::control::ensure(&directory),
        "reload" => process_supervisor::control::reload(&directory),
        other => {
            return Err(ManagementError::new(
                FailureKind::Unsupported,
                "control",
                format!("unknown control request: {other}"),
            ));
        }
    };
    result.map(map_snapshot).map_err(map_control_error)
}

pub(crate) fn reload_deployment(directory: &Path) -> Result<ManagementSnapshot, ManagementError> {
    process_supervisor::control::reload(directory)
        .map(map_snapshot)
        .map_err(map_control_error)
}

fn map_snapshot(snapshot: process_supervisor::SupervisorSnapshot) -> ManagementSnapshot {
    let runtime = match snapshot.runtime() {
        process_supervisor::WorkerState::Unknown => RuntimeState::Unknown,
        process_supervisor::WorkerState::Stopped => RuntimeState::Stopped,
        process_supervisor::WorkerState::Starting => RuntimeState::Starting,
        process_supervisor::WorkerState::Running => RuntimeState::Running,
        process_supervisor::WorkerState::Failed => RuntimeState::Failed,
        process_supervisor::WorkerState::CrashLoop => RuntimeState::CrashLoop,
        _ => RuntimeState::Unknown,
    };
    ManagementSnapshot::new(
        runtime,
        snapshot.revision(),
        snapshot.starts(),
        snapshot.detail().map(str::to_owned),
    )
}

fn map_control_error(error: process_supervisor::ControlError) -> ManagementError {
    let kind = match error.kind() {
        process_supervisor::ErrorKind::Unavailable => FailureKind::Unavailable,
        process_supervisor::ErrorKind::InvalidState => FailureKind::InvalidState,
        process_supervisor::ErrorKind::Unsupported => FailureKind::Unsupported,
        process_supervisor::ErrorKind::Startup => FailureKind::Startup,
        process_supervisor::ErrorKind::Io => FailureKind::Io,
        _ => FailureKind::Io,
    };
    ManagementError::new(kind, "control", error.detail())
}

/// Ask the managed supervisor to stop its worker and exit.
///
/// Written and flushed rather than awaited: the caller is usually the app that
/// quits right after, and a supervisor that is already gone must not delay that
/// exit.
pub(crate) fn stop(profile: &LocalProfile) -> io::Result<()> {
    process_supervisor::control::stop(&profile.directory().map_err(io::Error::other)?)
}

/// Ask the managed supervisor to stop its worker and exit, and wait until both
/// are gone.
///
/// The supervisor ends its worker and leaves on `v1 stop`, so waiting for its
/// deployment lock is waiting for the worker too. The request is repeated while
/// the endpoint still answers: a stop that raced a start must not leave a worker
/// behind.
///
/// A worker whose supervisor is gone has nothing left to ask, and a quit that
/// promises to stop the local service cannot leave it behind. Only that
/// deployment's own worker is signalled: the exact bundled executable, listening
/// on this deployment's endpoint. Nothing else is ever signalled.
pub(crate) fn shutdown(profile: &LocalProfile, timeout: Duration) -> Result<(), ManagementError> {
    let launch = match profile.launch() {
        // An attach-only profile owns no process: another operator does.
        None => return Ok(()),
        Some(launch) => launch,
    };
    let directory = profile.directory()?;
    let control = directory.join("control.sock");
    let worker = profile.socket().to_owned();
    let lock = directory.join("supervisor.lock");
    let own_worker = format!(
        "{} --listen {}",
        launch.daemon().display(),
        worker.display()
    );
    let deadline = Instant::now() + timeout;
    let mut killed = false;
    loop {
        if let Ok(mut stream) = UnixStream::connect(&control) {
            let _ = stream.set_write_timeout(Some(Duration::from_millis(200)));
            let _ = stream.write_all(b"v1 stop");
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
        let supervised = !supervisor_exited(&lock);
        if !supervised && listening(&worker) {
            // One polite round, then the one that cannot be ignored: a worker
            // may be draining a terminal, but not for the rest of the timeout.
            signal_own_worker(&own_worker, killed);
            killed = true;
        } else if !supervised {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(ManagementError::new(
                FailureKind::InvalidState,
                "stop",
                if supervised {
                    "the local supervisor did not exit in time"
                } else {
                    "a worker outside this app's supervisor still owns the endpoint"
                },
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The supervisor holds its deployment lock for as long as it lives; the probe
/// takes it only to learn that it can, and drops it at once.
fn supervisor_exited(lock: &Path) -> bool {
    match DeploymentLock::acquire(lock) {
        Ok(released) => {
            drop(released);
            true
        }
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => false,
        // No lock file, or one this user may not open: nothing holds a worker.
        Err(_) => true,
    }
}

/// Something still accepts connections on the worker's endpoint.
fn listening(socket: &Path) -> bool {
    UnixStream::connect(socket).is_ok()
}

/// Signals the process whose command line is exactly `command`, when there is
/// one: `kill` after the polite round.
///
/// The match is the whole command line of a process that is running now, so it
/// names this installation's worker on this deployment's endpoint. A PID from a
/// record file would name nothing that can be checked.
fn signal_own_worker(command: &str, kill: bool) {
    let Ok(output) = Command::new("/bin/ps")
        .args(["-axo", "pid=,command="])
        .output()
    else {
        return;
    };
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Some((pid, command_line)) = line.trim_start().split_once(' ') else {
            continue;
        };
        if command_line.trim() != command {
            continue;
        }
        let Ok(pid) = pid.parse::<libc::pid_t>() else {
            continue;
        };
        // SAFETY: `pid` is the live process whose own command line matched.
        unsafe {
            libc::kill(pid, if kill { libc::SIGKILL } else { libc::SIGTERM });
        }
    }
}
pub(crate) fn observe(profile: &LocalProfile) -> Result<ManagementSnapshot, ManagementError> {
    if profile.launch().is_none() {
        return Ok(ManagementSnapshot::new(
            RuntimeState::Unknown,
            0,
            0,
            Some("external profile; lifecycle is owned by its operator".into()),
        ));
    }
    match rpc(profile, "observe") {
        Ok(snapshot) => Ok(snapshot),
        Err(error) if error.kind() == FailureKind::Unavailable => {
            let path = profile.directory()?.join("status.json");
            let old = match read_json::<ManagementSnapshot>(&path) {
                Ok(old) => Some(old),
                Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            Ok(ManagementSnapshot::new(
                RuntimeState::Unknown,
                old.as_ref().map_or(0, ManagementSnapshot::revision),
                old.as_ref().map_or(0, ManagementSnapshot::starts),
                Some("local supervisor is unavailable; last process status is historical".into()),
            ))
        }
        Err(error) => Err(error),
    }
}
pub(crate) fn ensure(profile: &LocalProfile) -> Result<(), ManagementError> {
    let config = config(profile)?;
    let directory = profile.directory()?;
    ensure_private_directory(&directory)?;
    // BSD Unix socket paths are short. Fail without unlinking or spawning.
    if directory.join("control.sock").as_os_str().len() > 100 {
        return Err(ManagementError::new(
            FailureKind::Unsupported,
            "profile",
            "management socket path exceeds the portable Unix limit; use a shorter data root",
        ));
    }
    let deadline = Instant::now() + profile.timeout();
    let _lock = loop {
        match DeploymentLock::acquire(&directory.join("launch.lock")) {
            Ok(lock) => break lock,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20))
            }
            Err(e) => return Err(e.into()),
        }
    };
    // Earlier versions pinned absolute launch paths and the ambient environment
    // in this file. A deployment holds no host-specific state any more, so the
    // document is dead weight that could only block a moved or upgraded
    // installation.
    let _ = fs::remove_file(directory.join("deployment.json"));
    match rpc(profile, "ensure") {
        Ok(snapshot) => return check_snapshot(snapshot),
        Err(e) if e.kind() == FailureKind::Unavailable => {}
        Err(e) => return Err(e),
    }
    let mut command = Command::new(config.launch.supervisor());
    let diagnostics = directory.join("supervisor-stderr.log");
    let stderr = diagnostic_file(&diagnostics)?;
    command
        .arg("--state-dir")
        .arg(&directory)
        .arg("--endpoint")
        .arg(&config.socket)
        .arg("--worker")
        .arg(config.launch.daemon())
        .arg("--")
        .arg("--listen")
        .arg(&config.socket)
        .env_clear()
        .envs(config.launch.environment())
        .env("MORINO_UI_DATA_DIR", config.launch.data())
        .env("MORINO_SESSION_DIR", config.launch.sessions())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr);
    // SAFETY: only async-signal-safe setsid is called between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = command.spawn().map_err(|e| {
        ManagementError::new(
            FailureKind::Startup,
            "supervisor",
            format!("{}: {e}", config.launch.supervisor().display()),
        )
    })?;
    let result = (|| {
        loop {
            match rpc(profile, "ensure") {
                Ok(snapshot) => return check_snapshot(snapshot),
                Err(e) if e.kind() == FailureKind::Unavailable => {}
                Err(e) => return Err(e),
            }
            if let Some(status) = child.try_wait()? {
                return Err(ManagementError::new(
                    FailureKind::Startup,
                    "supervisor",
                    format!(
                        "supervisor exited {status}; inspect {}",
                        diagnostics.display()
                    ),
                ));
            }
            if Instant::now() >= deadline {
                return Err(ManagementError::new(
                    FailureKind::Startup,
                    "supervisor",
                    "management endpoint readiness timed out; process was not killed",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    })();
    // Readiness errors do not authorize killing the independent host. Reap it
    // eventually on EVERY return path, not only on successful readiness.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    result
}
fn check_snapshot(snapshot: ManagementSnapshot) -> Result<(), ManagementError> {
    if matches!(
        snapshot.runtime(),
        RuntimeState::Failed | RuntimeState::CrashLoop
    ) {
        Err(ManagementError::new(
            FailureKind::Startup,
            "worker",
            snapshot.detail().unwrap_or("worker failed"),
        ))
    } else {
        Ok(())
    }
}
fn diagnostic_file(path: &Path) -> io::Result<File> {
    let stderr = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = stderr.metadata()?;
    validate_file(&metadata)?;
    let named = fs::symlink_metadata(path)?;
    if (named.dev(), named.ino()) != (metadata.dev(), metadata.ino()) {
        return Err(io::Error::other(
            "diagnostic path changed during acquisition",
        ));
    }
    stderr.set_len(0)?;
    Ok(stderr)
}

pub(crate) fn read_binding(profile: &LocalProfile) -> Result<Option<String>, ManagementError> {
    match read_json(&profile.directory()?.join("backend.json")) {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
pub(crate) fn bind(profile: &LocalProfile, backend: &str) -> Result<(), ManagementError> {
    let directory = profile.directory()?;
    ensure_private_directory(&directory)?;
    let deadline = Instant::now() + profile.timeout();
    let _lock = loop {
        match DeploymentLock::acquire(&directory.join("binding.lock")) {
            Ok(lock) => break lock,
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(error) => return Err(error.into()),
        }
    };
    if read_binding(profile)?.is_some_and(|existing| existing != backend) {
        return Err(ManagementError::new(
            FailureKind::WrongBackend,
            "binding",
            "store backend changed",
        ));
    }
    // Only the store backend is worth recording: it is a portable identity, and
    // a different one means the endpoint now serves another store.
    write_json(&directory.join("backend.json"), &backend)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        fs::{self, OpenOptions},
        io::Read as _,
        os::unix::net::UnixListener,
        sync::{
            atomic::{AtomicUsize, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };

    use crate::{
        Connector, DaemonManager,
        model::{FailureKind, LocalLaunch, LocalProfile, ManagementError},
        shutdown_local, stop_local,
    };
    use octarium_paths::private::DeploymentLock;

    use super::{diagnostic_file, ensure, read_json};

    struct Fake {
        calls: AtomicUsize,
        fail: Option<FailureKind>,
    }
    impl Connector for Fake {
        type Connection = usize;
        fn connect(&self, _: &std::path::Path) -> Result<(usize, String), ManagementError> {
            let count = self.calls.fetch_add(1, Ordering::Relaxed);
            if let Some(kind) = self.fail {
                return Err(ManagementError::new(kind, "probe", "fixture refusal"));
            }
            Ok((
                count,
                if count == 0 {
                    "backend-one"
                } else {
                    "backend-two"
                }
                .into(),
            ))
        }
    }

    #[test]
    fn management_documents_refuse_fifos_without_waiting_for_a_writer() {
        use std::{ffi::CString, os::unix::ffi::OsStrExt};
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("document.json");
        let name = CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: name is a valid, NUL-terminated path and mode has no pointers.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (sender, receiver) = mpsc::channel();
        let reader_path = path.clone();
        let reader = thread::spawn(move || {
            let _ = sender.send(read_json::<String>(&reader_path));
        });
        let result = receiver.recv_timeout(Duration::from_millis(250));
        // Unblock a broken blocking implementation before asserting, so even RED
        // leaves no hung test process or detached reader.
        if result.is_err() {
            drop(
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .unwrap(),
            );
        }
        reader.join().unwrap();
        assert!(
            result
                .expect("FIFO open must not wait for a writer")
                .is_err()
        );
    }

    #[test]
    fn diagnostic_files_are_validated_before_truncation() {
        let directory = tempfile::tempdir().unwrap();
        let original = directory.path().join("important");
        fs::write(&original, b"preserve this content").unwrap();
        let diagnostics = directory.path().join("supervisor-stderr.log");
        fs::hard_link(&original, &diagnostics).unwrap();
        assert!(diagnostic_file(&diagnostics).is_err());
        assert_eq!(fs::read(&original).unwrap(), b"preserve this content");
    }

    #[test]
    fn a_managed_deployment_persists_only_the_store_binding() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let data = root.join("data");
        let launch = LocalLaunch::new("/no/daemon", "/no/supervisor", &data, data.join("sessions"));
        let profile = LocalProfile::managed(root.join("daemon.sock"), launch);
        let manager = DaemonManager::new(
            profile.clone(),
            Fake {
                calls: AtomicUsize::new(0),
                fail: None,
            },
        );
        assert_eq!(manager.connect().unwrap(), 0);
        let directory = profile.directory().unwrap();
        assert!(directory.join("backend.json").is_file());
        assert!(
            !directory.join("deployment.json").exists(),
            "no endpoint, executable or environment is written next to the user data"
        );
    }

    #[test]
    fn launching_drops_a_legacy_pin_before_spawning() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let data = root.join("data");
        let profile = LocalProfile::managed(
            root.join("daemon.sock"),
            LocalLaunch::new("/no/daemon", "/no/supervisor", &data, data.join("sessions")),
        );
        let directory = profile.directory().unwrap();
        fs::create_dir_all(&directory).unwrap();
        let legacy = directory.join("deployment.json");
        // What an earlier version wrote: absolute launch paths of another install.
        fs::write(
            &legacy,
            br#"{"socket":"/elsewhere/daemon.sock","launch":{"daemon":"/old/daemon","supervisor":"/old/supervisor","data":"/old/data","sessions":"/old/sessions","environment":{"PATH":"/old/bin"}}}"#,
        )
        .unwrap();
        let error = ensure(&profile).unwrap_err();
        assert_eq!(error.kind(), FailureKind::Startup);
        assert!(
            error.detail().starts_with("/no/supervisor"),
            "the recorded path is never reused: {}",
            error.detail()
        );
        assert!(!legacy.exists(), "host-specific launch state is not kept");
    }

    #[test]
    fn stop_local_asks_the_supervisor_and_refuses_attach_only_profiles() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let data = root.join("data");
        let launch = LocalLaunch::new("/no/daemon", "/no/supervisor", &data, data.join("sessions"));
        let profile = LocalProfile::managed(root.join("daemon.sock"), launch);
        let directory = profile.directory().unwrap();
        fs::create_dir_all(&directory).unwrap();
        let listener = UnixListener::bind(directory.join("control.sock")).unwrap();

        stop_local(&profile).unwrap();
        // The request is written, not awaited: the caller quits right after it.
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = String::new();
        stream.read_to_string(&mut request).unwrap();
        assert_eq!(request, "v1 stop");

        let attach = LocalProfile::attach("/unused");
        assert_eq!(
            stop_local(&attach).unwrap_err().kind(),
            FailureKind::Unsupported
        );
    }

    #[test]
    fn shutdown_local_answers_at_once_when_nothing_runs() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let data = root.join("data");
        let launch = LocalLaunch::new("/no/daemon", "/no/supervisor", &data, data.join("sessions"));
        let profile = LocalProfile::managed(root.join("daemon.sock"), launch);
        fs::create_dir_all(profile.directory().unwrap()).unwrap();

        // No supervisor holds the deployment, no worker listens: done, not waited on.
        shutdown_local(&profile, Duration::from_millis(500)).unwrap();
        // An attach-only profile owns no process, and that is not an error.
        shutdown_local(&LocalProfile::attach("/unused"), Duration::from_millis(50)).unwrap();
    }

    #[test]
    fn shutdown_local_reports_a_deployment_that_never_leaves() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let data = root.join("data");
        let launch = LocalLaunch::new("/no/daemon", "/no/supervisor", &data, data.join("sessions"));
        let profile = LocalProfile::managed(root.join("daemon.sock"), launch);
        let directory = profile.directory().unwrap();
        fs::create_dir_all(&directory).unwrap();
        // A live supervisor: its deployment lock is held for as long as it runs.
        let _running = DeploymentLock::acquire(&directory.join("supervisor.lock")).unwrap();

        let error = shutdown_local(&profile, Duration::from_millis(150)).unwrap_err();
        assert_eq!(error.kind(), FailureKind::InvalidState);
    }
}
