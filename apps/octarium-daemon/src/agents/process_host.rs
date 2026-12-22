//! Production `ProcessHost` implementation backed by `process-supervisor`'s
//! frozen `supervisor.v2` container socket (`Mode::Pipes`).
use std::{
    collections::HashMap,
    fs::File,
    future::Future,
    io::{self, Read as _, Write as _},
    os::fd::{FromRawFd, OwnedFd},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use octarium_agent_protocol::process_host::{
    AGENT_HANDOFF_SCHEMA, AdoptedPipes, AdoptionKey, AgentHandoffMeta, HostedProcess, HostedStdio,
    PipesSpawnSpec, ProcessHost,
};
use octarium_sync::PoisonExt;
use process_supervisor::container::client::{AttachedEvent, AttachedStream, ContainerClient};
use process_supervisor::container::protocol::Mode;
use tokio::sync::{mpsc, watch};

const DEFAULT_PIPES_LIMIT_BYTES: usize = 2 << 20;
const CHECKPOINT_TIMEOUT: Duration = Duration::from_secs(2);

struct PendingAdoption {
    proc_id: String,
    pid: u32,
    ack_cursor: u64,
    meta: AgentHandoffMeta,
}

struct ActivePipe {
    id: String,
    pid: u32,
    handoff_active: Arc<AtomicBool>,
    frozen: Arc<AtomicBool>,
    ack_cursor: Arc<AtomicU64>,
    exit_code: Arc<Mutex<Option<Option<i32>>>>,
    meta: Arc<Mutex<AgentHandoffMeta>>,
    stop_tx: watch::Sender<bool>,
    client: ContainerClient,
    runtime: tokio::runtime::Handle,
    registry: Arc<Mutex<HashMap<String, Arc<ActivePipe>>>>,
}

impl ActivePipe {
    fn is_handoff(&self) -> bool {
        self.frozen.load(Ordering::Acquire) || self.handoff_active.load(Ordering::Acquire)
    }

    fn checkpoint_and_detach(&self) {
        // Freeze FIRST so no retiring writer (including ACP drop `$/cancel_request`)
        // can send any bytes after handoff begins.
        self.frozen.store(true, Ordering::Release);
        let cursor = self.ack_cursor.load(Ordering::Acquire);
        let meta_bytes = {
            let meta = self.meta.lock_or_recover();
            serde_json::to_vec(&*meta).unwrap_or_default()
        };
        let client = self.client.clone();
        let id = self.id.clone();
        let _ = run_on_runtime(&self.runtime, async move {
            tokio::time::timeout(
                CHECKPOINT_TIMEOUT,
                client.proc_checkpoint(id, cursor, &meta_bytes),
            )
            .await
        });
        let _ = self.stop_tx.send(true);
    }
}

struct ActiveHandle(Arc<ActivePipe>);

impl HostedProcess for ActiveHandle {
    fn id(&self) -> &str {
        &self.0.id
    }

    fn pid(&self) -> u32 {
        self.0.pid
    }

    fn is_handoff(&self) -> bool {
        self.0.is_handoff()
    }

    fn try_exit_code(&self) -> Option<Option<i32>> {
        if let Some(code) = *self.0.exit_code.lock_or_recover() {
            return Some(code);
        }
        if self.0.is_handoff() {
            return Some(Some(0));
        }
        None
    }

    fn update_meta(&self, meta: AgentHandoffMeta) {
        *self.0.meta.lock_or_recover() = meta;
    }

    fn close(&self, graceful_ms: u64) -> Option<i32> {
        if self.0.is_handoff() {
            return Some(0);
        }
        self.0.frozen.store(true, Ordering::Release);
        let _ = self.0.stop_tx.send(true);
        self.0.registry.lock_or_recover().remove(&self.0.id);
        let client = self.0.client.clone();
        let id = self.0.id.clone();
        run_on_runtime(&self.0.runtime, async move {
            client.proc_close(id, graceful_ms).await
        })
        .ok()
        .flatten()
    }
}

/// Hosts agent subprocesses inside `process-supervisor` (`Mode::Pipes`) and
/// bridges them to ordinary OS stdio pipe FDs.
pub struct SupervisorProcessHost {
    client: ContainerClient,
    runtime: tokio::runtime::Handle,
    handoff_active: Arc<AtomicBool>,
    active: Arc<Mutex<HashMap<String, Arc<ActivePipe>>>>,
    pending_adoptions: Mutex<HashMap<AdoptionKey, PendingAdoption>>,
}

impl SupervisorProcessHost {
    pub fn new(client: ContainerClient, runtime: tokio::runtime::Handle) -> Self {
        Self {
            client,
            runtime,
            handoff_active: Arc::new(AtomicBool::new(false)),
            active: Arc::new(Mutex::new(HashMap::new())),
            pending_adoptions: Mutex::new(HashMap::new()),
        }
    }

    /// Scans `container.sock` for live `pipes` processes cleanly checkpointed
    /// by the retiring daemon. Dead, unplanned, or schema-mismatched entries
    /// are closed immediately so they never leak as orphans.
    pub async fn load_handoff_inventory(&self) -> usize {
        let Ok(summaries) = self.client.proc_list().await else {
            return 0;
        };
        let mut adoptable = 0usize;
        for summary in summaries {
            if summary.mode_kind != "pipes" {
                continue;
            }
            let decoded = B64
                .decode(summary.meta_b64.as_bytes())
                .ok()
                .and_then(|bytes| serde_json::from_slice::<AgentHandoffMeta>(&bytes).ok());
            let valid = summary.running
                && summary.clean_handoff
                && decoded.as_ref().is_some_and(|meta| {
                    meta.schema == AGENT_HANDOFF_SCHEMA && !meta.native_session_id.is_empty()
                });
            if !valid {
                let _ = self.client.proc_close(&summary.id, 200).await;
                continue;
            }
            let meta = decoded.expect("validated above");
            let key = AdoptionKey {
                agent_key: meta.agent_key.clone(),
                workspace: meta.workspace.clone(),
                native_session_id: meta.native_session_id.clone(),
            };
            self.pending_adoptions.lock_or_recover().insert(
                key,
                PendingAdoption {
                    proc_id: summary.id,
                    pid: summary.pid,
                    ack_cursor: summary.ack_cursor,
                    meta,
                },
            );
            adoptable += 1;
        }
        adoptable
    }

    #[cfg(unix)]
    fn build_active(
        &self,
        id: String,
        pid: u32,
        initial_cursor: u64,
        meta: AgentHandoffMeta,
        stream: AttachedStream,
    ) -> Result<HostedStdio, String> {
        let (stop_tx, stop_rx) = watch::channel(false);
        let active = Arc::new(ActivePipe {
            id: id.clone(),
            pid,
            handoff_active: Arc::clone(&self.handoff_active),
            frozen: Arc::new(AtomicBool::new(false)),
            ack_cursor: Arc::new(AtomicU64::new(initial_cursor)),
            exit_code: Arc::new(Mutex::new(None)),
            meta: Arc::new(Mutex::new(meta)),
            stop_tx,
            client: self.client.clone(),
            runtime: self.runtime.clone(),
            registry: Arc::clone(&self.active),
        });
        let (stdin, stdout, stderr) =
            bridge_attached(&self.runtime, Arc::clone(&active), stream, stop_rx)
                .map_err(|error| format!("creating agent stdio pipe bridge: {error}"))?;
        self.active
            .lock_or_recover()
            .insert(id, Arc::clone(&active));
        Ok(HostedStdio {
            stdin,
            stdout,
            stderr,
            process: Box::new(ActiveHandle(active)),
        })
    }
}

impl ProcessHost for SupervisorProcessHost {
    #[cfg(unix)]
    fn spawn_pipes(&self, spec: PipesSpawnSpec) -> Result<HostedStdio, String> {
        let meta_bytes = serde_json::to_vec(&spec.meta)
            .map_err(|error| format!("encoding agent handoff meta: {error}"))?;
        let client = self.client.clone();
        let id = spec.id.clone();
        let label = spec.label;
        let argv = spec.argv;
        let cwd = spec.cwd.to_string_lossy().into_owned();
        let env = spec.env;
        let (summary, stream) = run_on_runtime(&self.runtime, async move {
            let summary = client
                .proc_spawn(
                    &id,
                    label,
                    Mode::Pipes {
                        stdout_limit_bytes: DEFAULT_PIPES_LIMIT_BYTES,
                    },
                    argv,
                    cwd,
                    env,
                    &meta_bytes,
                )
                .await
                .map_err(|error| error.to_string())?;
            let (_, stream) = client
                .proc_attach(&id, 0)
                .await
                .map_err(|error| error.to_string())?;
            Ok::<_, String>((summary, stream))
        })?;
        self.build_active(summary.id, summary.pid, 0, spec.meta, stream)
    }

    #[cfg(unix)]
    fn adopt_pipes(&self, key: &AdoptionKey) -> Result<Option<AdoptedPipes>, String> {
        let Some(pending) = self.pending_adoptions.lock_or_recover().remove(key) else {
            return Ok(None);
        };
        let client = self.client.clone();
        let proc_id = pending.proc_id.clone();
        let from_cursor = pending.ack_cursor;
        let attached = run_on_runtime(&self.runtime, async move {
            client.proc_attach(&proc_id, from_cursor).await
        });
        let (summary, stream) = match attached {
            Ok(pair) => pair,
            Err(_) => return Ok(None),
        };
        if !summary.running {
            let client = self.client.clone();
            let id = summary.id.clone();
            let _ = run_on_runtime(
                &self.runtime,
                async move { client.proc_close(id, 100).await },
            );
            return Ok(None);
        }
        let stdio = self.build_active(
            summary.id,
            pending.pid,
            summary.ack_cursor,
            pending.meta.clone(),
            stream,
        )?;
        Ok(Some(AdoptedPipes {
            stdio,
            meta: pending.meta,
        }))
    }

    fn begin_handoff(&self) {
        if self.handoff_active.swap(true, Ordering::AcqRel) {
            return;
        }
        let pipes: Vec<Arc<ActivePipe>> = self
            .active
            .lock_or_recover()
            .drain()
            .map(|(_, pipe)| pipe)
            .collect();
        for pipe in pipes {
            pipe.checkpoint_and_detach();
        }
    }
}

enum WriterCmd {
    Write(Vec<u8>),
    Ack(u64),
    Stop,
}

#[cfg(unix)]
fn bridge_attached(
    runtime: &tokio::runtime::Handle,
    active: Arc<ActivePipe>,
    stream: AttachedStream,
    mut stop_rx: watch::Receiver<bool>,
) -> io::Result<(OwnedFd, OwnedFd, OwnedFd)> {
    let (stdin_r, stdin_w) = create_pipe()?;
    let (stdout_r, stdout_w) = create_pipe()?;
    let (stderr_r, stderr_w) = create_pipe()?;
    let (mut reader, mut writer) = stream.split();
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<WriterCmd>(128);

    // Local stdin pipe reader -> async writer channel.
    let stdin_tx = cmd_tx.clone();
    let stdin_frozen = Arc::clone(&active.frozen);
    std::thread::Builder::new()
        .name("sup-pipe-stdin".into())
        .spawn(move || {
            let mut file = File::from(stdin_r);
            let mut buf = [0u8; 16 * 1024];
            loop {
                match file.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if stdin_frozen.load(Ordering::Acquire) {
                            break;
                        }
                        if stdin_tx
                            .blocking_send(WriterCmd::Write(buf[..n].to_vec()))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        })?;

    // Async supervisor stream writer: checks `frozen` before EVERY byte sent.
    let writer_frozen = Arc::clone(&active.frozen);
    runtime.spawn(async move {
        while let Some(cmd) = cmd_rx.recv().await {
            match cmd {
                WriterCmd::Write(data) => {
                    if writer_frozen.load(Ordering::Acquire) {
                        let _ = writer.detach().await;
                        return;
                    }
                    if writer.write(&data).await.is_err() {
                        return;
                    }
                }
                WriterCmd::Ack(cursor) => {
                    if writer_frozen.load(Ordering::Acquire) {
                        let _ = writer.detach().await;
                        return;
                    }
                    if writer.ack(cursor).await.is_err() {
                        return;
                    }
                }
                WriterCmd::Stop => {
                    let _ = writer.detach().await;
                    return;
                }
            }
        }
        let _ = writer.detach().await;
    });

    // Dedicated OS pipe writers keep stdout/stderr writes from stalling Tokio workers.
    let (out_tx, out_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(64);
    let (err_tx, err_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(64);
    std::thread::Builder::new()
        .name("sup-pipe-stdout".into())
        .spawn(move || {
            let mut file = File::from(stdout_w);
            while let Ok(chunk) = out_rx.recv() {
                if file.write_all(&chunk).is_err() || file.flush().is_err() {
                    break;
                }
            }
        })?;
    std::thread::Builder::new()
        .name("sup-pipe-stderr".into())
        .spawn(move || {
            let mut file = File::from(stderr_w);
            while let Ok(chunk) = err_rx.recv() {
                if file.write_all(&chunk).is_err() || file.flush().is_err() {
                    break;
                }
            }
        })?;

    // Async supervisor stream reader.
    runtime.spawn(async move {
        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    let _ = cmd_tx.send(WriterCmd::Stop).await;
                    break;
                }
                event = reader.recv() => {
                    match event {
                        Ok(Some(AttachedEvent::Stdout { next, data, .. })) => {
                            if active.frozen.load(Ordering::Acquire) {
                                break;
                            }
                            if !data.is_empty() && out_tx.send(data).is_err() {
                                break;
                            }
                            active.ack_cursor.store(next, Ordering::Release);
                            let _ = cmd_tx.try_send(WriterCmd::Ack(next));
                        }
                        Ok(Some(AttachedEvent::Stderr(data))) => {
                            if active.frozen.load(Ordering::Acquire) {
                                break;
                            }
                            let _ = err_tx.try_send(data);
                        }
                        Ok(Some(AttachedEvent::Exited(code))) => {
                            *active.exit_code.lock_or_recover() = Some(code);
                            break;
                        }
                        Ok(None) | Err(_) => {
                            break;
                        }
                    }
                }
            }
        }
        // Dropping `out_tx` and `err_tx` cleanly closes the OS pipe write ends.
    });

    Ok((stdin_w, stdout_r, stderr_r))
}

#[cfg(unix)]
fn create_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds: [libc::c_int; 2] = [0; 2];
    // SAFETY: `fds` is a valid two-element buffer.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    for fd in fds {
        // SAFETY: `fd` is a valid descriptor just returned by `pipe`.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
        if flags >= 0 {
            let _ = unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) };
        }
    }
    // SAFETY: both descriptors are newly created and uniquely owned here.
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Execute a short supervisor RPC on `runtime` (so any returned `AttachedStream`
/// stays bound to `runtime`'s live reactor!) and block the calling OS/blocking
/// thread until it completes.
///
/// Never call this directly from an async task on a single-threaded Tokio runtime;
/// async callers must wrap blocking `HostedProcess`/`ProcessHost` calls in
/// `tokio::task::spawn_blocking`.
fn run_on_runtime<T, F>(runtime: &tokio::runtime::Handle, fut: F) -> T
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    runtime.spawn(async move {
        let result = fut.await;
        let _ = tx.send(result);
    });
    rx.recv().expect("supervisor RPC task panicked")
}
