//! Child process ownership: one long-lived agent process per session.
//!
//! The adapter keeps exactly one writer (the session thread) and one reader per
//! pipe. A start that never becomes ready still leaves physical custody here, so
//! a failed start cannot silently leave a process behind.
use std::{
    io::{BufRead, BufReader, Read as _, Write as _},
    process::{Child as StdChild, ChildStdin, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, SyncSender},
    },
    time::{Duration, Instant},
};

use octarium_sync::PoisonExt;

/// Grace between closing the agent's input and forcing a kill.
pub(crate) const GRACEFUL_STOP: Duration = Duration::from_millis(700);
/// Extra grace after a forced kill before a bounded stop gives up.
pub(crate) const FORCED_STOP: Duration = Duration::from_millis(500);
/// Bound on one line the agent may write; the decoder enforces the same bound.
pub(crate) const MAX_LINE: usize = 8 * 1024 * 1024;
const STDERR_TAIL: usize = 8 * 1024;

/// Wake/observation pair shared by the session thread and its producers.
pub(crate) struct Notify {
    count: Mutex<u64>,
    ready: Condvar,
}

impl Default for Notify {
    fn default() -> Self {
        Self {
            count: Mutex::new(0),
            ready: Condvar::new(),
        }
    }
}

impl Notify {
    pub(crate) fn bump(&self) {
        *self.count.lock_or_recover() += 1;
        self.ready.notify_all();
    }

    /// Wait for the next bump; `seen` is updated. Never waits longer than `limit`.
    pub(crate) fn wait(&self, seen: &mut u64, limit: Duration) {
        let guard = self.count.lock_or_recover();
        let (guard, _) = self
            .ready
            .wait_timeout_while(guard, limit, |count| *count == *seen)
            .unwrap_or_else(|poison| poison.into_inner());
        *seen = *guard;
    }
}

/// Physical stop report. `forced` means the graceful window was exceeded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Exit {
    pub(crate) forced: bool,
    pub(crate) code: Option<i32>,
}

/// One owned agent process plus the queues its session thread serves.
pub(crate) struct Channel {
    stop: Mutex<Option<Instant>>,
    report: Mutex<Option<Exit>>,
    finished: Condvar,
    pub(crate) running: AtomicBool,
    pub(crate) admission: Mutex<bool>,
    pub(crate) notify: Notify,
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    stderr: Mutex<String>,
}

impl Channel {
    fn new() -> Self {
        Self {
            stop: Mutex::new(None),
            report: Mutex::new(None),
            finished: Condvar::new(),
            running: AtomicBool::new(true),
            admission: Mutex::new(true),
            notify: Notify::default(),
            thread: Mutex::new(None),
            stderr: Mutex::new(String::new()),
        }
    }

    fn finish(&self, exit: Exit) {
        self.running.store(false, Ordering::Release);
        *self.report.lock_or_recover() = Some(exit);
        self.finished.notify_all();
        self.notify.bump();
    }

    /// Signal the session thread; safe from any thread.
    pub(crate) fn signal(&self) {
        self.notify.bump();
    }

    pub(crate) fn stderr_tail(&self) -> String {
        self.stderr.lock_or_recover().clone()
    }

    fn note_stderr(&self, line: &str) {
        let mut tail = self.stderr.lock_or_recover();
        if tail.len() + line.len() + 1 > STDERR_TAIL {
            let excess = tail.len() + line.len() + 1 - STDERR_TAIL;
            let cut = tail
                .char_indices()
                .map(|(index, _)| index)
                .find(|index| *index >= excess)
                .unwrap_or(tail.len());
            tail.drain(..cut);
        }
        if !tail.is_empty() {
            tail.push('\n');
        }
        tail.push_str(line);
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stop.lock_or_recover().is_some()
    }

    pub(crate) fn adopt_thread(&self, thread: std::thread::JoinHandle<()>) {
        *self.thread.lock_or_recover() = Some(thread);
    }

    /// Bounded, blocking stop. `None` means the physical stop is unresolved.
    pub(crate) fn stop(&self, timeout: Duration) -> Option<Exit> {
        let deadline = Instant::now() + timeout;
        {
            let mut admission = self.admission.lock_or_recover();
            *admission = false;
            let mut stop = self.stop.lock_or_recover();
            *stop = Some(stop.map_or(deadline, |old| old.min(deadline)));
        }
        self.signal();
        let report = self.report.lock_or_recover();
        let (report, _) = self
            .finished
            .wait_timeout_while(report, timeout, |report| report.is_none())
            .unwrap_or_else(|poison| poison.into_inner());
        let outcome = *report;
        drop(report);
        if outcome.is_some()
            && let Some(thread) = self.thread.lock_or_recover().take()
        {
            let _ = thread.join();
        }
        outcome
    }
}

/// Where a session thread gets its work.
pub(crate) struct Pipes<C> {
    pub(crate) lines: Receiver<String>,
    pub(crate) commands: Receiver<C>,
    pub(crate) channel: Arc<Channel>,
}

/// Spawn the agent and start its two readers.
#[cfg(unix)]
pub(crate) fn spawn<C: Send + 'static>(
    executable: &std::path::Path,
    arguments: &[std::ffi::OsString],
    workspace: &std::path::Path,
    home: &std::path::Path,
    commands: Receiver<C>,
) -> Result<(StdChild, ChildStdin, Pipes<C>), String> {
    use std::os::unix::process::CommandExt as _;

    let mut command = Command::new(executable);
    command
        .args(arguments)
        .current_dir(workspace)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // The agent must write to the same authority this adapter reads: an
        // override can never silently split the two views.
        .env("CLAUDE_CONFIG_DIR", home)
        .env("CLAUDE_CODE_ENTRYPOINT", "sdk-ts");
    // A separate process group lets one stop reclaim MCP servers and shells the
    // agent started, without signalling this process.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "Claude Code stdin is unavailable".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Claude Code stdout is unavailable".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Claude Code stderr is unavailable".to_owned())?;

    let channel = Arc::new(Channel::new());
    let (line_tx, lines) = std::sync::mpsc::sync_channel(512);
    {
        let channel = Arc::clone(&channel);
        std::thread::Builder::new()
            .name("octarium-claude-stdout".into())
            .spawn(move || read_stdout(stdout, line_tx, &channel))
            .map_err(|error| error.to_string())?;
    }
    {
        let channel = Arc::clone(&channel);
        std::thread::Builder::new()
            .name("octarium-claude-stderr".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    let Ok(line) = line else { break };
                    channel.note_stderr(&line);
                }
                channel.signal();
            })
            .map_err(|error| error.to_string())?;
    }
    Ok((
        child,
        stdin,
        Pipes {
            lines,
            commands,
            channel,
        },
    ))
}

#[cfg(unix)]
pub(crate) enum ChildBacking {
    Local(StdChild),
    Supervised(Box<dyn octarium_agent_protocol::process_host::HostedProcess>),
}

#[cfg(not(unix))]
pub(crate) enum ChildBacking {
    Local(StdChild),
}

#[cfg(unix)]
pub(crate) enum StdinWriter {
    Local(ChildStdin),
    Pipe(std::fs::File),
}

#[cfg(not(unix))]
pub(crate) enum StdinWriter {
    Local(ChildStdin),
}

impl StdinWriter {
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Local(stdin) => stdin.write_all(bytes),
            #[cfg(unix)]
            Self::Pipe(file) => file.write_all(bytes),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Local(stdin) => stdin.flush(),
            #[cfg(unix)]
            Self::Pipe(file) => file.flush(),
        }
    }
}

#[cfg(unix)]
fn start_pipe_readers<C: Send + 'static>(
    stdout: std::fs::File,
    stderr: std::fs::File,
    commands: Receiver<C>,
) -> Result<Pipes<C>, String> {
    let channel = Arc::new(Channel::new());
    let (line_tx, lines) = std::sync::mpsc::sync_channel(512);
    {
        let channel = Arc::clone(&channel);
        std::thread::Builder::new()
            .name("octarium-claude-stdout".into())
            .spawn(move || read_stdout(stdout, line_tx, &channel))
            .map_err(|error| error.to_string())?;
    }
    {
        let channel = Arc::clone(&channel);
        std::thread::Builder::new()
            .name("octarium-claude-stderr".into())
            .spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    let Ok(line) = line else { break };
                    channel.note_stderr(&line);
                }
                channel.signal();
            })
            .map_err(|error| error.to_string())?;
    }
    Ok(Pipes {
        lines,
        commands,
        channel,
    })
}

#[cfg(unix)]
pub(crate) fn spawn_supervised<C: Send + 'static>(
    host: &dyn octarium_agent_protocol::process_host::ProcessHost,
    spec: octarium_agent_protocol::process_host::PipesSpawnSpec,
    commands: Receiver<C>,
) -> Result<(ChildBacking, StdinWriter, Pipes<C>), String> {
    let stdio = host.spawn_pipes(spec)?;
    let pipes = start_pipe_readers(
        std::fs::File::from(stdio.stdout),
        std::fs::File::from(stdio.stderr),
        commands,
    )?;
    Ok((
        ChildBacking::Supervised(stdio.process),
        StdinWriter::Pipe(std::fs::File::from(stdio.stdin)),
        pipes,
    ))
}

#[cfg(unix)]
pub(crate) fn from_adopted<C: Send + 'static>(
    adopted: octarium_agent_protocol::process_host::AdoptedPipes,
    commands: Receiver<C>,
) -> Result<
    (
        ChildBacking,
        StdinWriter,
        Pipes<C>,
        octarium_agent_protocol::process_host::AgentHandoffMeta,
    ),
    String,
> {
    let pipes = start_pipe_readers(
        std::fs::File::from(adopted.stdio.stdout),
        std::fs::File::from(adopted.stdio.stderr),
        commands,
    )?;
    Ok((
        ChildBacking::Supervised(adopted.stdio.process),
        StdinWriter::Pipe(std::fs::File::from(adopted.stdio.stdin)),
        pipes,
        adopted.meta,
    ))
}

#[cfg(not(unix))]
pub(crate) fn spawn<C: Send + 'static>(
    _executable: &std::path::Path,
    _arguments: &[std::ffi::OsString],
    _workspace: &std::path::Path,
    _home: &std::path::Path,
    _commands: Receiver<C>,
) -> Result<(StdChild, ChildStdin, Pipes<C>), String> {
    Err("Claude Code sessions require Unix process ownership".into())
}

fn read_stdout(
    stdout: impl std::io::Read + Send + 'static,
    lines: SyncSender<String>,
    channel: &Channel,
) {
    let mut reader = BufReader::new(stdout);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        // Cap the read itself: a hostile or broken agent must not be able to
        // allocate an unbounded line before this adapter rejects it.
        let read = reader
            .by_ref()
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut buffer);
        let size = match read {
            Ok(0) => break,
            Ok(size) => size,
            Err(_) => break,
        };
        let terminated = buffer.last() == Some(&b'\n');
        if !terminated && size > MAX_LINE {
            if !drain_line(&mut reader) {
                break;
            }
            channel.note_stderr("Claude Code wrote an oversized frame");
            channel.signal();
            continue;
        }
        let payload = String::from_utf8_lossy(&buffer)
            .trim_end_matches(['\n', '\r'])
            .to_owned();
        if payload.is_empty() {
            continue;
        }
        if lines.send(payload).is_err() {
            break;
        }
        channel.signal();
    }
    channel.signal();
}

/// Discard the remainder of an oversized line. `false` means the pipe ended.
fn drain_line(reader: &mut impl BufRead) -> bool {
    let mut sink = Vec::new();
    loop {
        sink.clear();
        match reader.by_ref().take(64 * 1024).read_until(b'\n', &mut sink) {
            Ok(0) => return false,
            Ok(_) if sink.last() == Some(&b'\n') => return true,
            Ok(_) => {}
            Err(_) => return false,
        }
    }
}

/// A session thread's child handle: one writer, one waiter, one group kill.
pub(crate) struct Owned<C> {
    child: Option<ChildBacking>,
    stdin: Option<StdinWriter>,
    pub(crate) channel: Arc<Channel>,
    pub(crate) lines: Receiver<String>,
    pub(crate) commands: Receiver<C>,
    pub(crate) pid: i32,
}

impl<C> Owned<C> {
    pub(crate) fn new(child: StdChild, stdin: ChildStdin, pipes: Pipes<C>) -> Self {
        let pid = child.id() as i32;
        Self {
            child: Some(ChildBacking::Local(child)),
            stdin: Some(StdinWriter::Local(stdin)),
            channel: pipes.channel,
            lines: pipes.lines,
            commands: pipes.commands,
            pid,
        }
    }

    pub(crate) fn from_backing(
        child: ChildBacking,
        stdin: StdinWriter,
        pipes: Pipes<C>,
    ) -> Self {
        let pid = match &child {
            ChildBacking::Local(child) => child.id() as i32,
            #[cfg(unix)]
            ChildBacking::Supervised(proc) => proc.pid() as i32,
        };
        Self {
            child: Some(child),
            stdin: Some(stdin),
            channel: pipes.channel,
            lines: pipes.lines,
            commands: pipes.commands,
            pid,
        }
    }

    pub(crate) fn is_handoff(&self) -> bool {
        #[cfg(unix)]
        if let Some(ChildBacking::Supervised(proc)) = self.child.as_ref() {
            return proc.is_handoff();
        }
        false
    }

    pub(crate) fn update_meta(
        &self,
        meta: octarium_agent_protocol::process_host::AgentHandoffMeta,
    ) {
        #[cfg(unix)]
        if let Some(ChildBacking::Supervised(proc)) = self.child.as_ref() {
            proc.update_meta(meta);
        }
        #[cfg(not(unix))]
        let _ = meta;
    }

    pub(crate) fn write(&mut self, frame: &str) -> std::io::Result<()> {
        if self.is_handoff() {
            return Ok(());
        }
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "Claude Code input is closed",
            ));
        };
        stdin.write_all(frame.as_bytes())?;
        stdin.write_all(b"\n")?;
        stdin.flush()
    }

    pub(crate) fn close_input(&mut self) {
        if self.is_handoff() {
            return;
        }
        self.stdin = None;
    }

    /// `Some(code)` means the physical process has been reaped (or detached for handoff).
    pub(crate) fn try_wait(&mut self) -> Option<Option<i32>> {
        let child = self.child.as_mut()?;
        match child {
            ChildBacking::Local(local) => match local.try_wait() {
                Ok(Some(status)) => {
                    self.child = None;
                    Some(status.code())
                }
                Ok(None) => None,
                Err(_) => {
                    self.child = None;
                    Some(None)
                }
            },
            #[cfg(unix)]
            ChildBacking::Supervised(proc) => {
                if let Some(code) = proc.try_exit_code() {
                    if !proc.is_handoff() {
                        let _ = proc.close(200);
                    }
                    self.child = None;
                    Some(code)
                } else {
                    None
                }
            }
        }
    }

    pub(crate) fn kill_group(&self) {
        match self.child.as_ref() {
            Some(ChildBacking::Local(_)) => {
                // The child leads its own session, so its process group id equals its pid.
                unsafe {
                    libc::kill(-self.pid, libc::SIGKILL);
                }
            }
            #[cfg(unix)]
            Some(ChildBacking::Supervised(proc)) => {
                if !proc.is_handoff() {
                    let _ = proc.close(200);
                }
            }
            None => {}
        }
    }
}

impl<C> Drop for Owned<C> {
    fn drop(&mut self) {
        if self.is_handoff() {
            return;
        }
        self.kill_group();
        if let Some(ChildBacking::Local(mut child)) = self.child.take() {
            let _ = child.wait();
        }
    }
}

/// Session-thread bookkeeping shared with [`Channel`].
pub(crate) fn report_exit(channel: &Channel, exit: Exit) {
    channel.finish(exit);
}
