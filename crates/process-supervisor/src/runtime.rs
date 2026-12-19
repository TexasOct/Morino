//! One supervisor per private state directory. Only owned `Child` handles
//! authorize process control; PID records are diagnostics, never kill authority.
use std::{
    collections::VecDeque,
    fs,
    io::{self, Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    CONTAINER_SOCKET_NAME, CONTROL_SOCKET_NAME,
    container::{
        process::ContainerRegistry,
        protocol::{PROTOCOL_VERSION, WorkerHealth, WorkerStatus},
        server::{ContainerControl, ControlHandler, bind_container_socket, serve as serve_container},
    },
    fs_guard::{
        StateLock, ensure_private_directory, is_absent, prepare_private_socket_path, read_json,
        write_json,
    },
    model::{ControlError, EnvMode, ErrorKind, SupervisorConfig, SupervisorSnapshot, WorkerState},
};

const STDERR_LIMIT: usize = 8192;
const SOCKET_RELEASE_WAIT: Duration = Duration::from_secs(1);

static RELOAD_REQUESTED: AtomicBool = AtomicBool::new(false);
static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_sighup(_sig: libc::c_int) {
    RELOAD_REQUESTED.store(true, Ordering::Release);
}

extern "C" fn handle_stop_signal(_sig: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::Release);
}

fn install_signal_handlers() {
    RELOAD_REQUESTED.store(false, Ordering::Release);
    STOP_REQUESTED.store(false, Ordering::Release);
    // SAFETY: handlers only perform a single atomic bool store (async-signal-safe).
    unsafe {
        libc::signal(
            libc::SIGHUP,
            handle_sighup as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            handle_stop_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_stop_signal as *const () as libc::sighandler_t,
        );
    }
}

struct Worker {
    child: Child,
    stderr: Arc<Mutex<VecDeque<u8>>>,
    drained: std::sync::mpsc::Receiver<()>,
}

struct Supervisor {
    worker: Option<Worker>,
    snapshot: SupervisorSnapshot,
    attempts: VecDeque<u64>,
    config: SupervisorConfig,
    container_socket: Option<PathBuf>,
    next_autostart: Option<Instant>,
}

impl Supervisor {
    fn publish(&mut self, runtime: WorkerState, detail: Option<String>) -> io::Result<()> {
        self.snapshot = SupervisorSnapshot::new(
            runtime,
            self.snapshot.revision() + 1,
            self.snapshot.starts(),
            detail,
        );
        write_json(&self.config.state_dir.join("status.json"), &self.snapshot)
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
                WorkerState::Failed,
                Some(format!(
                    "owned worker exited {status}; stderr tail: {}",
                    String::from_utf8_lossy(&stderr)
                )),
            )?;
            if self.config.autostart {
                self.next_autostart = Some(Instant::now() + self.config.autostart_backoff);
            }
        }
        Ok(())
    }

    fn stop(&mut self) -> io::Result<()> {
        self.next_autostart = None;
        if let Some(mut worker) = self.worker.take() {
            let _ = worker.child.kill();
            let _ = worker.child.wait();
            let _ = worker.drained.recv_timeout(Duration::from_millis(100));
        }
        self.publish(WorkerState::Stopped, Some("stopped by control".into()))
    }

    fn stop_graceful(&mut self, timeout: Duration, reason: &str) -> io::Result<()> {
        self.next_autostart = None;
        self.terminate_worker(timeout);
        self.publish(WorkerState::Stopped, Some(reason.into()))
    }

    fn terminate_worker(&mut self, timeout: Duration) {
        let Some(mut worker) = self.worker.take() else {
            return;
        };
        let pid = worker.child.id();
        if pid > 0 && pid <= i32::MAX as u32 {
            // SAFETY: `pid` is our live owned child handle.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
        let deadline = Instant::now() + timeout;
        let mut exited = false;
        while Instant::now() < deadline {
            match worker.child.try_wait() {
                Ok(Some(_)) => {
                    exited = true;
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(_) => break,
            }
        }
        if !exited {
            let _ = worker.child.kill();
            let _ = worker.child.wait();
        }
        let _ = worker.drained.recv_timeout(Duration::from_millis(100));
    }

    fn wait_endpoint_released(&self, timeout: Duration) {
        let Some(endpoint) = &self.config.worker.endpoint else {
            return;
        };
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match std::os::unix::net::UnixStream::connect(endpoint) {
                Ok(_) => thread::sleep(Duration::from_millis(20)),
                Err(error) if is_absent(&error) => return,
                Err(_) => return,
            }
        }
    }

    /// Planned hot-reload of the worker binary without stopping hosted container
    /// processes or consuming the crash-loop restart budget.
    fn reload(&mut self) -> io::Result<()> {
        self.reconcile()?;
        self.next_autostart = None;
        self.terminate_worker(self.config.reload_grace);
        self.wait_endpoint_released(SOCKET_RELEASE_WAIT);
        self.spawn_worker()
    }

    fn ensure(&mut self) -> io::Result<()> {
        self.reconcile()?;
        if self.worker.is_some() {
            return Ok(());
        }
        self.next_autostart = None;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_secs();
        let window_secs = self.config.restart_window.as_secs();
        while self
            .attempts
            .front()
            .is_some_and(|time| now.saturating_sub(*time) > window_secs)
        {
            self.attempts.pop_front();
        }
        let blocked = self.attempts.len() >= self.config.max_restarts;
        if let Some(endpoint) = &self.config.worker.endpoint {
            match std::os::unix::net::UnixStream::connect(endpoint) {
                Ok(_) => {
                    if blocked {
                        return Ok(());
                    }
                    return self.publish(
                        WorkerState::Unknown,
                        Some("endpoint already exists; process remains externally owned".into()),
                    );
                }
                Err(error) if is_absent(&error) => {}
                Err(error) => return Err(error),
            }
        }
        if blocked {
            return self.publish(
                WorkerState::CrashLoop,
                Some("restart budget exhausted within window; automatic startup is blocked".into()),
            );
        }
        if self.snapshot.runtime() == WorkerState::CrashLoop {
            self.publish(
                WorkerState::Stopped,
                Some("restart budget restored; the next start is allowed".into()),
            )?;
        }
        self.attempts.push_back(now);
        write_json(
            &self.config.state_dir.join("restart-window.json"),
            &self.attempts,
        )?;
        self.spawn_worker()
    }

    fn spawn_worker(&mut self) -> io::Result<()> {
        self.snapshot = SupervisorSnapshot::new(
            WorkerState::Starting,
            self.snapshot.revision() + 1,
            self.snapshot.starts() + 1,
            None,
        );
        write_json(&self.config.state_dir.join("status.json"), &self.snapshot)?;
        let spec = &self.config.worker;
        let mut command = Command::new(&spec.program);
        command.args(&spec.args);
        match &spec.env_mode {
            EnvMode::Inherit => {}
            EnvMode::Clear(vars) => {
                command.env_clear().envs(vars);
            }
        }
        if let Some(container_sock) = &self.container_socket {
            command.env(&spec.container_socket_env, container_sock);
        }
        let result = command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match result {
            Ok(child) => child,
            Err(error) => {
                return self.publish(
                    WorkerState::Failed,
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
        self.publish(WorkerState::Running, None)
    }
}

struct ContainerHost {
    socket_path: PathBuf,
    control_rx: std::sync::mpsc::Receiver<(
        ContainerControl,
        usize,
        std::sync::mpsc::Sender<Result<WorkerStatus, String>>,
    )>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl ContainerHost {
    fn start(state_dir: &Path) -> Result<Self, ControlError> {
        let socket_path = state_dir.join(CONTAINER_SOCKET_NAME);
        if socket_path.as_os_str().len() > 100 {
            return Err(ControlError::new(
                ErrorKind::Unsupported,
                "container",
                "container socket path exceeds the portable Unix limit; use a shorter state directory",
            ));
        }
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("sup-container")
            .enable_all()
            .build()
            .map_err(|e| {
                ControlError::new(
                    ErrorKind::Startup,
                    "container",
                    format!("building container runtime: {e}"),
                )
            })?;
        let listener = {
            let _entered = runtime.enter();
            bind_container_socket(&socket_path).map_err(|e| {
                ControlError::new(
                    ErrorKind::Startup,
                    "container",
                    format!("binding {}: {e}", socket_path.display()),
                )
            })?
        };
        let registry = Arc::new(
            ContainerRegistry::new(state_dir.join("procs")).map_err(|e| {
                ControlError::new(
                    ErrorKind::Startup,
                    "container",
                    format!("creating procs directory: {e}"),
                )
            })?,
        );
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        let (control_tx, control_rx) = std::sync::mpsc::channel();
        let handler: ControlHandler = Arc::new(move |action, hosted_procs| {
            let (reply_tx, reply_rx) = std::sync::mpsc::channel();
            control_tx
                .send((action, hosted_procs, reply_tx))
                .map_err(|_| "supervisor loop closed".to_owned())?;
            reply_rx
                .recv_timeout(Duration::from_secs(15))
                .map_err(|_| "supervisor control timed out".to_owned())?
        });
        let task_sock = socket_path.clone();
        let thread = thread::Builder::new()
            .name("sup-container-host".into())
            .spawn(move || {
                runtime.block_on(serve_container(
                    &task_sock,
                    listener,
                    registry,
                    handler,
                    shutdown_rx,
                ));
            })
            .map_err(|e| {
                ControlError::new(
                    ErrorKind::Startup,
                    "container",
                    format!("spawning container thread: {e}"),
                )
            })?;
        Ok(Self {
            socket_path,
            control_rx,
            shutdown_tx,
            thread: Some(thread),
        })
    }

    fn shutdown(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = fs::remove_file(&self.socket_path);
    }
}

fn worker_status_from(snapshot: &SupervisorSnapshot, hosted_procs: usize) -> WorkerStatus {
    let health = match snapshot.runtime() {
        WorkerState::CrashLoop => WorkerHealth::CrashLoop,
        WorkerState::Stopped => WorkerHealth::Stopped,
        _ => WorkerHealth::Running,
    };
    WorkerStatus {
        protocol: PROTOCOL_VERSION.to_owned(),
        health,
        detail: snapshot.detail().map(str::to_owned),
        hosted_procs,
    }
}

/// Run the supervisor loop in the current process until stopped via `v1 stop`,
/// `ShutdownAll`, `SIGTERM`, or `SIGINT`.
pub fn serve(config: SupervisorConfig) -> Result<(), ControlError> {
    let state_dir = config.state_dir.clone();
    step(
        "directory",
        ensure_private_directory(&state_dir).map_err(Into::into),
    )?;
    let _lock = step(
        "lock",
        StateLock::acquire(&state_dir.join("supervisor.lock")).map_err(Into::into),
    )?;
    let control_path = state_dir.join(CONTROL_SOCKET_NAME);
    step(
        "endpoint",
        prepare_private_socket_path(&control_path).map_err(Into::into),
    )?;
    let listener = step("endpoint", UnixListener::bind(&control_path).map_err(Into::into))?;
    step(
        "endpoint",
        fs::set_permissions(&control_path, fs::Permissions::from_mode(0o600)).map_err(Into::into),
    )?;
    step(
        "endpoint",
        listener.set_nonblocking(true).map_err(Into::into),
    )?;
    let old = match read_json::<SupervisorSnapshot>(&state_dir.join("status.json")) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            SupervisorSnapshot::new(WorkerState::Stopped, 0, 0, None)
        }
        Err(error) => return Err(step("status", Err::<(), _>(error.into())).unwrap_err()),
    };
    let attempts = match read_json::<VecDeque<u64>>(&state_dir.join("restart-window.json")) {
        Ok(attempts) if attempts.len() <= config.max_restarts => attempts,
        Ok(_) => return Err(io::Error::other("invalid persisted restart window").into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => VecDeque::new(),
        Err(error) => return Err(step("budget", Err::<(), _>(error.into())).unwrap_err()),
    };

    let mut container_host = Some(step("container", ContainerHost::start(&state_dir))?);
    let container_socket = container_host.as_ref().map(|h| h.socket_path.clone());

    install_signal_handlers();

    let autostart = config.autostart;
    let stop_grace = config.stop_grace;
    let mut supervisor = Supervisor {
        worker: None,
        snapshot: old,
        attempts,
        config,
        container_socket,
        next_autostart: None,
    };

    if autostart
        && let Err(error) = supervisor.ensure()
    {
        let _ = supervisor.publish(WorkerState::Failed, Some(error.to_string()));
    }

    let outcome = loop {
        if STOP_REQUESTED.swap(false, Ordering::AcqRel) {
            let _ = supervisor.stop_graceful(stop_grace, "stopped by signal");
            break Ok(());
        }
        if RELOAD_REQUESTED.swap(false, Ordering::AcqRel)
            && let Err(error) = supervisor.reload()
        {
            let _ = supervisor.publish(WorkerState::Failed, Some(error.to_string()));
        }
        if let Err(error) = supervisor.reconcile() {
            break Err(step("reconcile", Err::<(), _>(error.into())).unwrap_err());
        }
        if autostart
            && supervisor.worker.is_none()
            && supervisor.snapshot.runtime() != WorkerState::CrashLoop
            && supervisor
                .next_autostart
                .is_some_and(|at| Instant::now() >= at)
            && let Err(error) = supervisor.ensure()
        {
            let _ = supervisor.publish(WorkerState::Failed, Some(error.to_string()));
        }

        if let Some(host) = &container_host {
            let mut should_stop = false;
            while let Ok((action, hosted_procs, reply_tx)) = host.control_rx.try_recv() {
                match action {
                    ContainerControl::Observe => {
                        let _ = reply_tx.send(Ok(worker_status_from(
                            &supervisor.snapshot,
                            hosted_procs,
                        )));
                    }
                    ContainerControl::WorkerRestart { planned } => {
                        let result = if planned {
                            supervisor.reload()
                        } else {
                            supervisor.terminate_worker(stop_grace);
                            supervisor.wait_endpoint_released(SOCKET_RELEASE_WAIT);
                            supervisor.ensure()
                        };
                        match result {
                            Ok(()) => {
                                let _ = reply_tx.send(Ok(worker_status_from(
                                    &supervisor.snapshot,
                                    hosted_procs,
                                )));
                            }
                            Err(error) => {
                                let _ = reply_tx.send(Err(error.to_string()));
                            }
                        }
                    }
                    ContainerControl::ShutdownAll => {
                        let _ = supervisor
                            .stop_graceful(stop_grace, "stopped by container shutdown");
                        let _ = reply_tx.send(Ok(worker_status_from(
                            &supervisor.snapshot,
                            hosted_procs,
                        )));
                        should_stop = true;
                        break;
                    }
                }
            }
            if should_stop {
                break Ok(());
            }
        }

        match listener.accept() {
            Ok((mut stream, _)) => {
                // Best-effort socket options: on macOS a fire-and-forget peer
                // (e.g. `v1 stop`) that shuts down and closes immediately can
                // make setsockopt return EINVAL while its request bytes remain
                // readable in the receive buffer.
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                let mut bytes = Vec::new();
                if Read::by_ref(&mut stream)
                    .take(33)
                    .read_to_end(&mut bytes)
                    .is_ok()
                {
                    if bytes.as_slice() == b"v1 stop" {
                        if let Err(e) = step("stop", supervisor.stop().map_err(Into::into)) {
                            break Err(e);
                        }
                        if let Ok(reply) = serde_json::to_vec(&supervisor.snapshot) {
                            let _ = stream.write_all(&reply);
                        }
                        break Ok(());
                    }
                    let result = match bytes.as_slice() {
                        b"v1 observe" => Ok(()),
                        b"v1 ensure" => supervisor.ensure(),
                        b"v1 reload" => supervisor.reload(),
                        _ => continue,
                    };
                    if let Err(error) = result {
                        let runtime = if supervisor.snapshot.runtime() == WorkerState::CrashLoop {
                            WorkerState::CrashLoop
                        } else {
                            WorkerState::Failed
                        };
                        if let Err(e) = supervisor
                            .publish(runtime, Some(error.to_string()))
                            .map_err(|e| ControlError::new(ErrorKind::Io, "publish", e.to_string()))
                        {
                            break Err(e);
                        }
                    }
                    if let Ok(reply) = serde_json::to_vec(&supervisor.snapshot) {
                        let _ = stream.write_all(&reply);
                    }
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::Interrupted
                        | io::ErrorKind::ConnectionAborted
                ) =>
            {
                thread::sleep(Duration::from_millis(20))
            }
            Err(error) => break Err(step("accept", Err::<(), _>(error.into())).unwrap_err()),
        }
    };

    if let Some(mut host) = container_host.take() {
        host.shutdown();
    }
    let _ = fs::remove_file(&control_path);
    outcome
}

fn step<T>(stage: &'static str, result: Result<T, ControlError>) -> Result<T, ControlError> {
    result.map_err(|error| ControlError::new(error.kind(), stage, error.detail().to_owned()))
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        os::unix::net::UnixListener,
        path::Path,
        time::{SystemTime, UNIX_EPOCH},
    };

    use crate::model::{SupervisorConfig, SupervisorSnapshot, WorkerSpec, WorkerState};

    use super::Supervisor;

    fn make_supervisor(
        directory: &Path,
        program: &Path,
        snapshot: SupervisorSnapshot,
        attempts: VecDeque<u64>,
    ) -> Supervisor {
        let worker =
            WorkerSpec::new(program, Vec::new()).with_endpoint(Some(directory.join("worker.sock")));
        Supervisor {
            worker: None,
            snapshot,
            attempts,
            config: SupervisorConfig::new(directory, worker),
            container_socket: None,
            next_autostart: None,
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
        let _external = UnixListener::bind(directory.path().join("worker.sock")).unwrap();
        let stamp = now();
        let mut supervisor = make_supervisor(
            directory.path(),
            Path::new("/missing"),
            SupervisorSnapshot::new(WorkerState::CrashLoop, 4, 3, None),
            VecDeque::from([stamp, stamp, stamp]),
        );
        supervisor.ensure().unwrap();
        assert_eq!(supervisor.snapshot.runtime(), WorkerState::CrashLoop);
        assert_eq!(supervisor.snapshot.starts(), 3);
    }

    #[test]
    fn an_expired_budget_allows_one_more_start() {
        let directory = tempfile::tempdir().unwrap();
        let mut supervisor = make_supervisor(
            directory.path(),
            Path::new("/missing"),
            SupervisorSnapshot::new(WorkerState::CrashLoop, 4, 3, None),
            VecDeque::from([0, 0, 0]),
        );
        supervisor.ensure().unwrap();
        assert_eq!(supervisor.snapshot.starts(), 4);
        assert_eq!(supervisor.snapshot.runtime(), WorkerState::Failed);
    }

    #[test]
    fn reload_replaces_worker_pid_without_consuming_crash_loop_budget() {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("fake-worker.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\ntrap 'exit 0' TERM\nwhile :; do sleep 0.1; done\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut supervisor = make_supervisor(
            directory.path(),
            &script,
            SupervisorSnapshot::new(WorkerState::Stopped, 0, 0, None),
            VecDeque::new(),
        );
        supervisor.ensure().unwrap();
        assert_eq!(supervisor.attempts.len(), 1);
        let first_pid = supervisor.worker.as_ref().unwrap().child.id();

        for _ in 0..5 {
            supervisor.reload().unwrap();
            assert_eq!(supervisor.snapshot.runtime(), WorkerState::Running);
        }
        let last_pid = supervisor.worker.as_ref().unwrap().child.id();
        assert_ne!(first_pid, last_pid);
        assert_eq!(
            supervisor.attempts.len(),
            1,
            "planned reloads must never consume the crash-loop budget"
        );
        supervisor.stop().unwrap();
    }
}
