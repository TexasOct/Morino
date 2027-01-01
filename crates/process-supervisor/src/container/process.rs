//! OS process container holding both PTY and piped-stdio children.
use std::{
    collections::{HashMap, VecDeque},
    ffi::OsStr,
    fs,
    future::poll_fn,
    io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rust_pty::{ExitStatus, NativePtySystem, PtyConfig, PtyMaster, PtySystem, WindowSize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    process::Command,
    sync::{Notify, mpsc},
};

use super::protocol::{
    DEFAULT_PTY_RING_BYTES, MAX_META_BYTES, Mode, ProcSummary, STDERR_TAIL_BYTES,
};

#[derive(Debug)]
pub struct ContainerError {
    pub code: &'static str,
    pub detail: String,
}

impl ContainerError {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

pub enum ProcCommand {
    Write(Vec<u8>),
    Resize {
        rows: u16,
        cols: u16,
        pixel_width: u16,
        pixel_height: u16,
    },
    Signal(i32),
    Close {
        graceful: Duration,
        done: tokio::sync::oneshot::Sender<Option<i32>>,
    },
}

pub struct BufferState {
    pub first: u64,
    pub bytes: VecDeque<u8>,
    pub ack_cursor: u64,
    pub stderr_tail: VecDeque<u8>,
    pub stderr_total: u64,
    pub stderr_bytes: VecDeque<(u64, Vec<u8>)>,
    pub running: bool,
    pub stdout_eof: bool,
    pub exit_code: Option<i32>,
    pub meta_b64: String,
    pub clean_handoff: bool,
    pub closed: bool,
}

impl BufferState {
    pub fn next_cursor(&self) -> u64 {
        self.first + self.bytes.len() as u64
    }

    pub fn append_pty(&mut self, data: &[u8], limit: usize) {
        self.bytes.extend(data);
        if self.bytes.len() > limit {
            let excess = self.bytes.len() - limit;
            self.bytes.drain(..excess);
            self.first += excess as u64;
        }
    }

    pub fn append_pipes(&mut self, data: &[u8]) {
        self.bytes.extend(data);
    }

    pub fn append_stderr(&mut self, data: &[u8]) {
        self.stderr_tail.extend(data);
        if self.stderr_tail.len() > STDERR_TAIL_BYTES {
            let excess = self.stderr_tail.len() - STDERR_TAIL_BYTES;
            self.stderr_tail.drain(..excess);
        }
        self.stderr_total += data.len() as u64;
        self.stderr_bytes
            .push_back((self.stderr_total, data.to_vec()));
        while self.stderr_bytes.len() > 256 {
            self.stderr_bytes.pop_front();
        }
    }

    pub fn advance_ack(&mut self, cursor: u64, is_pipes: bool) -> bool {
        let end = self.next_cursor();
        let clamped = cursor.min(end);
        if clamped <= self.ack_cursor {
            return false;
        }
        self.ack_cursor = clamped;
        if is_pipes && clamped > self.first {
            let drop_len = (clamped - self.first) as usize;
            let actual = drop_len.min(self.bytes.len());
            self.bytes.drain(..actual);
            self.first += actual as u64;
        }
        true
    }
}

pub struct HostedProc {
    pub id: String,
    pub label: String,
    pub mode_kind: &'static str,
    pub is_pipes: bool,
    pub pid: u32,
    pub runtime_dir: PathBuf,
    pub state: Mutex<BufferState>,
    pub output_notify: Notify,
    pub ack_notify: Notify,
    pub tx: mpsc::Sender<ProcCommand>,
    pub finished: AtomicBool,
    pub finish_notify: Notify,
}

impl HostedProc {
    pub fn summary(&self) -> ProcSummary {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        ProcSummary {
            id: self.id.clone(),
            label: self.label.clone(),
            mode_kind: self.mode_kind.to_owned(),
            pid: self.pid,
            running: s.running,
            exit_code: s.exit_code,
            first_cursor: s.first,
            next_cursor: s.next_cursor(),
            ack_cursor: s.ack_cursor,
            clean_handoff: s.clean_handoff,
            runtime_dir: self.runtime_dir.display().to_string(),
            meta_b64: s.meta_b64.clone(),
        }
    }

    pub fn mark_attached(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.clean_handoff = false;
    }

    pub fn ack(&self, cursor: u64) {
        let changed = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.advance_ack(cursor, self.is_pipes)
        };
        if changed {
            self.ack_notify.notify_waiters();
        }
    }

    pub fn checkpoint(
        &self,
        ack_cursor: u64,
        meta_b64: String,
    ) -> Result<ProcSummary, ContainerError> {
        let decoded = STANDARD
            .decode(meta_b64.as_bytes())
            .map_err(|e| ContainerError::new("invalid_meta", format!("meta base64: {e}")))?;
        if decoded.len() > MAX_META_BYTES {
            return Err(ContainerError::new(
                "meta_too_large",
                format!("meta exceeds {MAX_META_BYTES} bytes"),
            ));
        }
        let summary = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.advance_ack(ack_cursor, self.is_pipes);
            s.meta_b64 = meta_b64;
            s.clean_handoff = true;
            ProcSummary {
                id: self.id.clone(),
                label: self.label.clone(),
                mode_kind: self.mode_kind.to_owned(),
                pid: self.pid,
                running: s.running,
                exit_code: s.exit_code,
                first_cursor: s.first,
                next_cursor: s.next_cursor(),
                ack_cursor: s.ack_cursor,
                clean_handoff: s.clean_handoff,
                runtime_dir: self.runtime_dir.display().to_string(),
                meta_b64: s.meta_b64.clone(),
            }
        };
        self.ack_notify.notify_waiters();
        Ok(summary)
    }

    pub fn read_stdout(&self, cursor: u64, max_bytes: usize) -> (u64, u64, bool, Vec<u8>) {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let gap = cursor < s.first;
        let start = cursor.max(s.first);
        let end = s.next_cursor();
        if start >= end {
            return (s.first, end, gap, Vec::new());
        }
        let offset = (start - s.first) as usize;
        let len = (end - start).min(max_bytes as u64) as usize;
        let data: Vec<u8> = s.bytes.iter().skip(offset).take(len).copied().collect();
        (s.first, start + data.len() as u64, gap, data)
    }

    pub fn read_stderr(&self, since_total: u64) -> (u64, Vec<Vec<u8>>) {
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut chunks = Vec::new();
        for (end_total, data) in &s.stderr_bytes {
            if *end_total > since_total {
                chunks.push(data.clone());
            }
        }
        (s.stderr_total, chunks)
    }

    pub fn is_running(&self) -> bool {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).running
    }

    pub fn stdout_eof(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stdout_eof
    }

    pub fn next_cursor(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .next_cursor()
    }

    pub fn exit_code(&self) -> Option<i32> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .exit_code
    }
}

pub struct ContainerRegistry {
    procs_root: PathBuf,
    procs: Mutex<HashMap<String, Arc<HostedProc>>>,
}

impl ContainerRegistry {
    pub fn new(procs_root: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&procs_root)?;
        fs::set_permissions(&procs_root, fs::Permissions::from_mode(0o700))?;
        Ok(Self {
            procs_root,
            procs: Mutex::new(HashMap::new()),
        })
    }

    fn validate_id(id: &str) -> Result<(), ContainerError> {
        if id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(ContainerError::new("invalid_id", "invalid process id"));
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn spawn(
        &self,
        id: String,
        label: String,
        mode: Mode,
        argv: Vec<String>,
        cwd: String,
        env: Vec<(String, String)>,
        meta_b64: String,
    ) -> Result<ProcSummary, ContainerError> {
        Self::validate_id(&id)?;
        if argv.is_empty() {
            return Err(ContainerError::new(
                "invalid_argv",
                "argv must not be empty",
            ));
        }
        let decoded = STANDARD
            .decode(meta_b64.as_bytes())
            .map_err(|e| ContainerError::new("invalid_meta", format!("meta base64: {e}")))?;
        if decoded.len() > MAX_META_BYTES {
            return Err(ContainerError::new(
                "meta_too_large",
                format!("meta exceeds {MAX_META_BYTES} bytes"),
            ));
        }
        if self
            .procs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&id)
        {
            return Err(ContainerError::new(
                "already_exists",
                "process id already exists",
            ));
        }

        let runtime_dir = self.procs_root.join(&id);
        fs::create_dir_all(&runtime_dir)
            .map_err(|e| ContainerError::new("io", format!("create runtime dir: {e}")))?;
        fs::set_permissions(&runtime_dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| ContainerError::new("io", format!("chmod runtime dir: {e}")))?;

        let (tx, rx) = mpsc::channel(64);
        let hosted = match mode {
            Mode::Pty {
                rows,
                cols,
                pixel_width,
                pixel_height,
            } => {
                spawn_pty(
                    id.clone(),
                    label,
                    argv,
                    cwd,
                    env,
                    meta_b64,
                    runtime_dir.clone(),
                    (rows, cols, pixel_width, pixel_height),
                    tx,
                    rx,
                )
                .await
            }
            Mode::Pipes { stdout_limit_bytes } => {
                let limit = stdout_limit_bytes.max(1024);
                spawn_pipes(
                    id.clone(),
                    label,
                    argv,
                    cwd,
                    env,
                    meta_b64,
                    runtime_dir.clone(),
                    limit,
                    tx,
                    rx,
                )
                .await
            }
        };
        let hosted = match hosted {
            Ok(p) => p,
            Err(err) => {
                let _ = fs::remove_dir_all(&runtime_dir);
                return Err(err);
            }
        };
        let summary = hosted.summary();
        self.procs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, hosted);
        Ok(summary)
    }

    pub fn list(&self) -> Vec<ProcSummary> {
        let mut items: Vec<_> = self
            .procs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|p| p.summary())
            .collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        items
    }

    pub fn get(&self, id: &str) -> Result<Arc<HostedProc>, ContainerError> {
        self.procs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
            .ok_or_else(|| ContainerError::new("not_found", format!("unknown process {id}")))
    }

    pub fn count(&self) -> usize {
        self.procs.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub async fn close(&self, id: &str, graceful: Duration) -> Result<Option<i32>, ContainerError> {
        let proc = self
            .procs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
            .ok_or_else(|| ContainerError::new("not_found", format!("unknown process {id}")))?;
        Ok(close_hosted(proc, graceful).await)
    }

    pub async fn shutdown_all(&self) {
        let procs: Vec<_> = self
            .procs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, p)| p)
            .collect();
        for proc in procs {
            let _ = close_hosted(proc, Duration::from_millis(500)).await;
        }
        let _ = fs::remove_dir_all(&self.procs_root);
    }
}

async fn close_hosted(proc: Arc<HostedProc>, graceful: Duration) -> Option<i32> {
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    if proc
        .tx
        .send(ProcCommand::Close {
            graceful,
            done: done_tx,
        })
        .await
        .is_ok()
    {
        let _ = tokio::time::timeout(graceful + Duration::from_secs(2), done_rx).await;
    }
    if !proc.finished.load(Ordering::Acquire) {
        signal_pgid(proc.pid, libc::SIGKILL);
        let _ = tokio::time::timeout(Duration::from_secs(1), proc.finish_notify.notified()).await;
    }
    let _ = fs::remove_dir_all(&proc.runtime_dir);
    proc.exit_code()
}

fn signal_pgid(pid: u32, sig: i32) {
    if pid > 0 && pid <= i32::MAX as u32 {
        // SAFETY: `pid` is a child process group leader owned by this registry.
        unsafe {
            libc::kill(-(pid as i32), sig);
        }
    }
}

fn status_code(status: ExitStatus) -> i32 {
    match status {
        ExitStatus::Exited(code) => code,
        ExitStatus::Signaled(sig) => 128 + sig,
    }
}

#[allow(clippy::too_many_arguments)]
async fn spawn_pty(
    id: String,
    label: String,
    argv: Vec<String>,
    cwd: String,
    env: Vec<(String, String)>,
    meta_b64: String,
    runtime_dir: PathBuf,
    (rows, cols, pixel_width, pixel_height): (u16, u16, u16, u16),
    tx: mpsc::Sender<ProcCommand>,
    mut rx: mpsc::Receiver<ProcCommand>,
) -> Result<Arc<HostedProc>, ContainerError> {
    let mut cfg = PtyConfig::builder()
        .working_directory(Path::new(&cwd))
        .window_size(cols, rows)
        .env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .env("TERM_PROGRAM", "ghostty")
        .env_remove("TERM_PROGRAM_VERSION")
        .env_remove("GHOSTTY_RESOURCES_DIR");
    for (k, v) in &env {
        cfg = cfg.env(k, v);
    }
    let cfg = cfg.build();
    let program = &argv[0];
    let args: Vec<_> = argv[1..].iter().map(OsStr::new).collect();
    let (mut master, mut child) = NativePtySystem::spawn(program, &args, &cfg)
        .await
        .map_err(|e| ContainerError::new("spawn_failed", format!("pty spawn: {e}")))?;
    if pixel_width > 0 || pixel_height > 0 {
        let _ = master.resize(WindowSize::with_pixels(
            cols,
            rows,
            pixel_width,
            pixel_height,
        ));
    }
    let pid = child.pid();
    let hosted = Arc::new(HostedProc {
        id,
        label,
        mode_kind: "pty",
        is_pipes: false,
        pid,
        runtime_dir,
        state: Mutex::new(BufferState {
            first: 0,
            bytes: VecDeque::new(),
            ack_cursor: 0,
            stderr_tail: VecDeque::new(),
            stderr_total: 0,
            stderr_bytes: VecDeque::new(),
            running: true,
            stdout_eof: false,
            exit_code: None,
            meta_b64,
            clean_handoff: false,
            closed: false,
        }),
        output_notify: Notify::new(),
        ack_notify: Notify::new(),
        tx,
        finished: AtomicBool::new(false),
        finish_notify: Notify::new(),
    });

    let task_proc = Arc::clone(&hosted);
    tokio::spawn(async move {
        let mut pending: VecDeque<u8> = VecDeque::new();
        let mut exited: Option<(i32, Instant)> = None;
        let mut eof = false;
        let mut close_done: Option<tokio::sync::oneshot::Sender<Option<i32>>> = None;
        let mut kill_at: Option<Instant> = None;
        let mut killed = false;

        loop {
            if let Some(deadline) = kill_at
                && !killed
                && Instant::now() >= deadline
            {
                signal_pgid(pid, libc::SIGKILL);
                let _ = child.kill();
                killed = true;
            }
            if exited.is_none()
                && let Ok(Some(status)) = child.try_wait()
            {
                exited = Some((status_code(status), Instant::now()));
            }
            if let Some((code, at)) = exited
                && (eof || at.elapsed() >= Duration::from_millis(120) || killed)
            {
                let mut s = task_proc.state.lock().unwrap_or_else(|e| e.into_inner());
                s.running = false;
                s.stdout_eof = true;
                s.exit_code = Some(code);
                s.closed = true;
                drop(s);
                task_proc.finished.store(true, Ordering::Release);
                task_proc.output_notify.notify_waiters();
                task_proc.finish_notify.notify_waiters();
                if let Some(done) = close_done.take() {
                    let _ = done.send(Some(code));
                }
                break;
            }

            let read_enabled = !eof;
            let write_enabled = !pending.is_empty();
            let io_fut = poll_fn(|cx| {
                let mut progressed = false;
                if read_enabled {
                    let mut buf = [0u8; 16 * 1024];
                    for _ in 0..8 {
                        let mut rbuf = ReadBuf::new(&mut buf);
                        match Pin::new(&mut master).poll_read(cx, &mut rbuf) {
                            Poll::Ready(Ok(())) => {
                                let filled = rbuf.filled();
                                if filled.is_empty() {
                                    eof = true;
                                    progressed = true;
                                    break;
                                }
                                task_proc
                                    .state
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .append_pty(filled, DEFAULT_PTY_RING_BYTES);
                                task_proc.output_notify.notify_waiters();
                                progressed = true;
                            }
                            Poll::Ready(Err(err)) if err.raw_os_error() == Some(libc::EIO) => {
                                eof = true;
                                progressed = true;
                                break;
                            }
                            Poll::Ready(Err(_)) => {
                                eof = true;
                                progressed = true;
                                break;
                            }
                            Poll::Pending => break,
                        }
                    }
                }
                if write_enabled && !pending.is_empty() {
                    let (front, _) = pending.as_slices();
                    if !front.is_empty() {
                        match Pin::new(&mut master).poll_write(cx, front) {
                            Poll::Ready(Ok(n)) if n > 0 => {
                                pending.drain(..n);
                                progressed = true;
                            }
                            Poll::Ready(Err(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                            Poll::Ready(Err(_)) => {
                                pending.clear();
                                progressed = true;
                            }
                            _ => {}
                        }
                    }
                }
                if progressed {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            });

            tokio::select! {
                () = io_fut, if read_enabled || write_enabled => {}
                cmd = rx.recv() => {
                    match cmd {
                        Some(ProcCommand::Write(data)) => pending.extend(data),
                        Some(ProcCommand::Resize { rows, cols, pixel_width, pixel_height }) => {
                            let _ = master.resize(WindowSize::with_pixels(cols, rows, pixel_width, pixel_height));
                        }
                        Some(ProcCommand::Signal(sig)) => signal_pgid(pid, sig),
                        Some(ProcCommand::Close { graceful, done }) => {
                            close_done = Some(done);
                            if kill_at.is_none() {
                                signal_pgid(pid, libc::SIGHUP);
                                kill_at = Some(Instant::now() + graceful);
                            }
                        }
                        None => {
                            if kill_at.is_none() {
                                signal_pgid(pid, libc::SIGHUP);
                                kill_at = Some(Instant::now() + Duration::from_millis(500));
                            }
                        }
                    }
                }
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    });

    Ok(hosted)
}

#[allow(clippy::too_many_arguments)]
async fn spawn_pipes(
    id: String,
    label: String,
    argv: Vec<String>,
    cwd: String,
    env: Vec<(String, String)>,
    meta_b64: String,
    runtime_dir: PathBuf,
    stdout_limit_bytes: usize,
    tx: mpsc::Sender<ProcCommand>,
    mut rx: mpsc::Receiver<ProcCommand>,
) -> Result<Arc<HostedProc>, ContainerError> {
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    for (k, v) in &env {
        cmd.env(k, v);
    }
    // SAFETY: setpgid(0, 0) is async-signal-safe between fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| ContainerError::new("spawn_failed", format!("pipes spawn: {e}")))?;
    let pid = child.id().unwrap_or(0);
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| ContainerError::new("spawn_failed", "stdin missing"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| ContainerError::new("spawn_failed", "stdout missing"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| ContainerError::new("spawn_failed", "stderr missing"))?;

    let hosted = Arc::new(HostedProc {
        id,
        label,
        mode_kind: "pipes",
        is_pipes: true,
        pid,
        runtime_dir,
        state: Mutex::new(BufferState {
            first: 0,
            bytes: VecDeque::new(),
            ack_cursor: 0,
            stderr_tail: VecDeque::new(),
            stderr_total: 0,
            stderr_bytes: VecDeque::new(),
            running: true,
            stdout_eof: false,
            exit_code: None,
            meta_b64,
            clean_handoff: false,
            closed: false,
        }),
        output_notify: Notify::new(),
        ack_notify: Notify::new(),
        tx,
        finished: AtomicBool::new(false),
        finish_notify: Notify::new(),
    });

    // Stdout pump: strictly backpressured by `stdout_limit_bytes` & `ack_cursor`.
    // Child exit does NOT stop this pump: it drains until OS pipe EOF so no byte is lost.
    let out_proc = Arc::clone(&hosted);
    tokio::spawn(async move {
        let mut buf = vec![0u8; 4096.min(stdout_limit_bytes)];
        loop {
            let space = {
                let s = out_proc.state.lock().unwrap_or_else(|e| e.into_inner());
                stdout_limit_bytes.saturating_sub(s.bytes.len())
            };
            if space == 0 {
                let notified = out_proc.ack_notify.notified();
                tokio::select! {
                    () = notified => continue,
                    () = tokio::time::sleep(Duration::from_millis(50)) => continue,
                }
            }
            let want = buf.len().min(space);
            match stdout.read(&mut buf[..want]).await {
                Ok(0) | Err(_) => {
                    let mut s = out_proc.state.lock().unwrap_or_else(|e| e.into_inner());
                    s.stdout_eof = true;
                    drop(s);
                    out_proc.output_notify.notify_waiters();
                    break;
                }
                Ok(n) => {
                    out_proc
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .append_pipes(&buf[..n]);
                    out_proc.output_notify.notify_waiters();
                }
            }
        }
    });

    // Stderr pump: bounded tail only.
    let err_proc = Arc::clone(&hosted);
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match stderr.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    err_proc
                        .state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .append_stderr(&buf[..n]);
                    err_proc.output_notify.notify_waiters();
                }
            }
        }
    });

    // Stdin + lifecycle driver.
    let life_proc = Arc::clone(&hosted);
    tokio::spawn(async move {
        let mut close_done: Option<tokio::sync::oneshot::Sender<Option<i32>>> = None;
        let mut kill_at: Option<Instant> = None;
        let mut killed = false;
        let mut stdin_open = true;

        loop {
            if let Some(deadline) = kill_at
                && !killed
                && Instant::now() >= deadline
            {
                signal_pgid(pid, libc::SIGKILL);
                let _ = child.start_kill();
                killed = true;
            }
            if let Ok(Some(status)) = child.try_wait() {
                let code = status.code().or_else(|| {
                    use std::os::unix::process::ExitStatusExt;
                    status.signal().map(|s| 128 + s)
                });
                let mut s = life_proc.state.lock().unwrap_or_else(|e| e.into_inner());
                s.running = false;
                s.exit_code = code;
                s.closed = true;
                drop(s);
                life_proc.finished.store(true, Ordering::Release);
                life_proc.output_notify.notify_waiters();
                life_proc.ack_notify.notify_waiters();
                life_proc.finish_notify.notify_waiters();
                if let Some(done) = close_done.take() {
                    let _ = done.send(code);
                }
                break;
            }
            tokio::select! {
                cmd = rx.recv() => {
                    match cmd {
                        Some(ProcCommand::Write(data)) if stdin_open => {
                            if stdin.write_all(&data).await.is_err() || stdin.flush().await.is_err() {
                                stdin_open = false;
                            }
                        }
                        Some(ProcCommand::Write(_)) => {}
                        Some(ProcCommand::Resize { .. }) => {}
                        Some(ProcCommand::Signal(sig)) => signal_pgid(pid, sig),
                        Some(ProcCommand::Close { graceful, done }) => {
                            close_done = Some(done);
                            stdin_open = false;
                            let _ = stdin.shutdown().await;
                            if kill_at.is_none() {
                                signal_pgid(pid, libc::SIGTERM);
                                kill_at = Some(Instant::now() + graceful);
                            }
                        }
                        None => {
                            stdin_open = false;
                            if kill_at.is_none() {
                                signal_pgid(pid, libc::SIGTERM);
                                kill_at = Some(Instant::now() + Duration::from_millis(500));
                            }
                        }
                    }
                }
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    });

    Ok(hosted)
}
