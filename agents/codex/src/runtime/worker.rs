//! One event-driven async I/O owner per app-server process. Async readiness
//! waits for pipe/command/exit events; no transport polling timer drives notifications.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::File,
    io::{Error, ErrorKind, Read, Write},
    os::{
        fd::{AsRawFd, OwnedFd, RawFd},
        unix::process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use morino_agent_protocol::{
    AgentDiagnostic, AgentEvent, AgentLaunchRequest, AgentStartError, ExtensionReply,
    HistoryAnchor, NativeSessionIdentity, PromptDelivery, ResponsePayload, SessionIntent,
    SessionOperation, ThinkingLevel,
    intent::ExtensionAnswer,
    process_host::{
        AGENT_HANDOFF_SCHEMA, AdoptionKey, AgentHandoffMeta, HostedProcess, PipesSpawnSpec,
    },
    response::{AgentCommand, CommandInventory},
};
use morino_domain::session::{event::SessionEvent, permission::PermissionConsumer};
use morino_sync::PoisonExt;
use serde_json::{Value, json};
use tokio::{
    io::{
        Interest,
        unix::{AsyncFd, AsyncFdReadyGuard},
    },
    signal::unix::{Signal, SignalKind},
    sync::Notify,
};

use super::{
    AsyncTaskHandle, COMMAND_CAPACITY, CatalogRequest, Command, Completion, Emitter, Handle,
    Physical,
};
use crate::{
    CodexConfig, KEY, MODE_OPTION,
    protocol::{self, MAX_FRAME, MAX_HISTORY, Projection, notifications::valid_thread_settings},
    storage,
};

mod permissions;
mod policy;
mod settings;
#[cfg(test)]
mod tests;

const WRITE_BYTES: usize = 8 * 1024 * 1024;
const BACKGROUND_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PENDING_APPROVALS: usize = 16;
const MAX_STALE_SKILLS_REFRESHES: usize = 16;
const MAX_SKILL_DESCRIPTION_BYTES: usize = 65536;

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn failure(detail: impl Into<String>, phase: &'static str) -> AgentStartError {
    AgentStartError::Transport {
        detail: detail.into(),
        phase,
        reason: "protocol",
    }
}
fn nonblocking(fd: &impl AsRawFd) -> std::io::Result<()> {
    // File descriptor remains owned by the passed pipe/stream throughout.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0
        || unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
    {
        Err(Error::last_os_error())
    } else {
        Ok(())
    }
}
fn terminate(pid: u32) {
    // The launched child owns its own process group; never target a global name.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

/// Process diagnostics never compete with protocol events for queue capacity.
#[derive(Default)]
struct StderrTail(VecDeque<u8>);

impl StderrTail {
    const CAPACITY: usize = 8 * 1024;

    fn push(&mut self, bytes: &[u8]) {
        let bytes = &bytes[bytes.len().saturating_sub(Self::CAPACITY)..];
        let discard = (self.0.len() + bytes.len()).saturating_sub(Self::CAPACITY);
        self.0.drain(..discard);
        self.0.extend(bytes);
    }

    fn with_detail(&mut self, mut message: String) -> String {
        let text = String::from_utf8_lossy(self.0.make_contiguous());
        let text = text.trim();
        if !text.is_empty() {
            let start = text.char_indices().rev().nth(511).map_or(0, |(i, _)| i);
            message.push_str("\nCodex stderr: ");
            message.push_str(&text[start..]);
        }
        message
    }
}

struct TerminalReservation {
    emitter: Emitter,
    remaining: usize,
}
impl TerminalReservation {
    fn emit(&mut self, event: AgentEvent) {
        self.emitter.emit(event, true);
        self.remaining -= 1;
    }
}
impl Drop for TerminalReservation {
    fn drop(&mut self) {
        self.emitter.release(self.remaining);
    }
}

struct PipeFd(File);

impl AsRawFd for PipeFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

fn into_async_fd<T: Into<OwnedFd>>(fd: T, interest: Interest) -> std::io::Result<AsyncFd<PipeFd>> {
    let file = File::from(fd.into());
    nonblocking(&file)?;
    // SAFETY: the fd is owned by `PipeFd` for the whole `AsyncFd` lifetime.
    unsafe { AsyncFd::register_with_interest(PipeFd(file), interest) }.map_err(Error::from)
}

enum ChildBacking {
    Local(Child),
    Supervised(Arc<dyn HostedProcess>),
}

impl ChildBacking {
    fn is_handoff(&self) -> bool {
        match self {
            Self::Local(_) => false,
            Self::Supervised(hosted) => hosted.is_handoff(),
        }
    }

    fn update_meta(&self, meta: AgentHandoffMeta) {
        if let Self::Supervised(hosted) = self {
            hosted.update_meta(meta);
        }
    }

    fn try_wait_exit(&mut self) -> Result<Option<Option<i32>>, String> {
        match self {
            Self::Local(child) => loop {
                match child.try_wait() {
                    Ok(Some(status)) => return Ok(Some(status.code())),
                    Ok(None) => return Ok(None),
                    Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                    Err(error) => {
                        return Err(format!("Codex process exit could not be observed: {error}"));
                    }
                }
            },
            Self::Supervised(hosted) => Ok(hosted.try_exit_code()),
        }
    }
}

fn prepare_shutdown(
    worker: &mut Worker,
    terminal: &mut Option<TerminalReservation>,
    outcome: Result<(), String>,
) {
    let handoff = worker.child.is_handoff();
    let unexpected_exit = !handoff
        && worker.physical.stop.lock_or_recover().is_none()
        && matches!(worker.exit, Some(code) if code != Some(0));
    if !handoff && (outcome.is_err() || unexpected_exit || worker.startup.is_some()) {
        // One bounded nonblocking pass catches final writes without waiting on
        // descendants that inherited the pipe. Preserve the original failure.
        if !worker.error_eof {
            let _ = worker.read_stderr();
        }
    }
    let error = outcome.err().or_else(|| {
        unexpected_exit.then(|| match worker.exit.flatten() {
            Some(code) => format!("Codex exited with status {code}"),
            None => "Codex terminated without an exit code".into(),
        })
    });
    if !handoff && let Some(error) = error {
        let error = worker.stderr_tail.with_detail(error);
        if let Some(startup) = worker.startup.take() {
            let _ = startup.send(Err(failure(error.clone(), "handshake")));
        }
        if let Some(terminal) = terminal.as_mut() {
            terminal.emit(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                code: "codex_transport".into(),
                detail: error,
            }));
        }
    }
    // Close admission before cleanup, even when an OS reap error may
    // keep physical ownership unresolved beyond the caller's deadline.
    *worker.physical.admission.lock_or_recover() = false;
    worker
        .physical
        .stop
        .lock_or_recover()
        .get_or_insert(Instant::now());
    if worker.subagents.observed()
        && let Some(owner) = worker.projection.as_ref().map(|p| p.thread.clone())
    {
        let next_rev = worker.subagent_revision.saturating_add(1);
        let epoch = crate::subagents::epoch(&owner, worker.emitter.generation());
        if let Some(snapshot) = worker.subagents.snapshot(
            &owner,
            &epoch,
            next_rev,
            morino_domain::session::subagents::observation::ObservationFreshness::Disconnected,
        ) {
            worker.subagent_revision = next_rev;
            let _ = worker
                .emitter
                .event(AgentEvent::Session(SessionEvent::Subagents(
                    morino_domain::session::subagents::SubagentEvent::Observation(
                        morino_domain::session::subagents::observation::ObservationEvent::Snapshot(
                            Some(snapshot),
                        ),
                    ),
                )));
        }
    }
    if worker.subagent_liveness_active == Some(true) {
        worker.subagent_liveness_active = Some(false);
        let _ = worker
            .emitter
            .event(AgentEvent::Session(SessionEvent::SessionLiveness(
                morino_domain::session::subagents::SessionLiveness {
                    active: false,
                    subagents_registered: true,
                },
            )));
    }
    worker.pending.clear();
    worker.pending_subagent_refresh.clear();
    worker.pending_subagent_inspect.clear();
    worker.subagents.clear_subscriptions();
    worker.approvals.clear();
    worker.physical.approvals.lock_or_recover().clear();
    while worker.commands.try_recv().is_ok() {}
    while worker.subagent_commands.try_recv().is_ok() {}
    if handoff {
        if worker.exit.is_none() {
            worker.exit = Some(Some(0));
        }
        return;
    }
    // Any protocol failure abandons producers and physically reaps before
    // reporting completion.
    if worker.exit.is_none() {
        worker.forced = true;
    }
    // Only local children own a process group here; supervised children are
    // closed through their container handle in `reap_child_*`.
    if matches!(worker.child, ChildBacking::Local(_)) {
        terminate(worker.pid);
    }
}

fn complete_shutdown(
    mut worker: Worker,
    mut terminal: Option<TerminalReservation>,
    physical: &Arc<Physical>,
    done: &Arc<(Mutex<bool>, Condvar)>,
) {
    let code = worker.exit.flatten();
    if let Some(startup) = worker.startup.take() {
        let _ = startup.send(Err(failure(
            worker
                .stderr_tail
                .with_detail("Codex exited during initialization".into()),
            "handshake",
        )));
    }
    physical.running.store(false, Ordering::Release);
    if let Some(terminal) = terminal.as_mut() {
        terminal.emit(AgentEvent::Exited { code });
    }
    let forced = worker.forced;
    drop(worker);
    drop(terminal);
    physical.finish(forced, code);
    *done.0.lock_or_recover() = true;
    done.1.notify_all();
}

fn reap_child_blocking(child: &mut ChildBacking, exit: &mut Option<Option<i32>>) {
    if exit.is_some() {
        return;
    }
    match child {
        ChildBacking::Local(child) => loop {
            match child.wait() {
                Ok(status) => {
                    *exit = Some(status.code());
                    break;
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        },
        ChildBacking::Supervised(hosted) => {
            if hosted.is_handoff() {
                *exit = Some(Some(0));
            } else {
                *exit = Some(hosted.close(200));
            }
        }
    }
}

async fn reap_child_async(
    child: &mut ChildBacking,
    exit: &mut Option<Option<i32>>,
    mut sigchld: Option<&mut Signal>,
) {
    if exit.is_some() {
        return;
    }
    match child {
        ChildBacking::Local(child) => loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    *exit = Some(status.code());
                    break;
                }
                Ok(None) => {
                    if let Some(signal) = sigchld.as_deref_mut() {
                        let _ =
                            tokio::time::timeout(Duration::from_millis(20), signal.recv()).await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        },
        ChildBacking::Supervised(hosted) => {
            if hosted.is_handoff() {
                *exit = Some(Some(0));
            } else {
                let hosted = Arc::clone(hosted);
                let code = tokio::task::spawn_blocking(move || hosted.close(200))
                    .await
                    .ok()
                    .flatten();
                *exit = Some(code);
            }
        }
    }
}

struct WorkerGuard {
    worker: Option<Worker>,
    terminal: Option<TerminalReservation>,
    physical: Arc<Physical>,
    done: Arc<(Mutex<bool>, Condvar)>,
}

impl WorkerGuard {
    async fn finalize(mut self, outcome: Result<(), String>, sigchld: Option<&mut Signal>) {
        let mut worker = self.worker.take().expect("worker owned until finalize");
        prepare_shutdown(&mut worker, &mut self.terminal, outcome);
        reap_child_async(&mut worker.child, &mut worker.exit, sigchld).await;
        complete_shutdown(worker, self.terminal.take(), &self.physical, &self.done);
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if let Some(mut worker) = self.worker.take() {
            prepare_shutdown(
                &mut worker,
                &mut self.terminal,
                Err("Codex protocol worker panicked".into()),
            );
            reap_child_blocking(&mut worker.child, &mut worker.exit);
            complete_shutdown(worker, self.terminal.take(), &self.physical, &self.done);
        }
    }
}

async fn wait_readable(fd: &AsyncFd<PipeFd>) -> std::io::Result<AsyncFdReadyGuard<'_, PipeFd>> {
    fd.readable().await
}

async fn wait_writable(
    fd: Option<&AsyncFd<PipeFd>>,
) -> std::io::Result<AsyncFdReadyGuard<'_, PipeFd>> {
    match fd {
        Some(fd) => fd.writable().await,
        None => std::future::pending().await,
    }
}

async fn wait_child_signal(sigchld: Option<&mut Signal>) {
    match sigchld {
        Some(signal) => {
            let _ = signal.recv().await;
        }
        None => tokio::time::sleep(Duration::from_millis(20)).await,
    }
}

async fn wait_deadline(next: Option<Instant>) {
    match next {
        Some(deadline) => tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await,
        None => std::future::pending().await,
    }
}

pub(super) struct Ready {
    pub(super) home: PathBuf,
    pub(super) native: Option<NativeSessionIdentity>,
}
pub(super) type StartupReceiver = mpsc::Receiver<Result<Ready, AgentStartError>>;

fn mcp_launch_overrides(
    mcp_servers: &[morino_agent_protocol::BuiltinMcpServer],
) -> (Vec<String>, Vec<(String, String)>) {
    let mut args = Vec::new();
    let mut env = Vec::new();
    for (idx, server) in mcp_servers.iter().enumerate() {
        let valid_name = !server.name.is_empty()
            && server
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !valid_name {
            continue;
        }
        let env_var = if server.name == "morino" {
            "MORINO_MCP_TOKEN".to_owned()
        } else {
            format!("MORINO_MCP_TOKEN_{idx}")
        };
        let url_toml = serde_json::to_string(&server.url).unwrap_or_default();
        let env_toml = serde_json::to_string(&env_var).unwrap_or_default();
        args.push("-c".to_owned());
        args.push(format!("mcp_servers.{}.url={url_toml}", server.name));
        args.push("-c".to_owned());
        args.push(format!(
            "mcp_servers.{}.bearer_token_env_var={env_toml}",
            server.name
        ));
        args.push("-c".to_owned());
        args.push(format!("mcp_servers.{}.enabled=true", server.name));
        env.push((env_var, server.bearer_token.clone()));
    }
    (args, env)
}

pub(super) fn spawn(
    config: &CodexConfig,
    request: AgentLaunchRequest,
    emitter: Emitter,
    runtime: &tokio::runtime::Handle,
    permission_consumer: Option<PermissionConsumer>,
) -> Result<(Handle, StartupReceiver), AgentStartError> {
    let catalog_only = config.catalog_only;
    let (mcp_args, mcp_env) = if catalog_only {
        (Vec::new(), Vec::new())
    } else {
        mcp_launch_overrides(&request.mcp_servers)
    };
    let resume = request
        .resume
        .as_ref()
        .map(storage::decode)
        .transpose()
        .map_err(|detail| AgentStartError::InvalidResume { detail })?;
    let native_claim = if catalog_only {
        None
    } else {
        resume
            .as_ref()
            .map(|native| storage::Claim::acquire(storage::claim_key(native)))
            .transpose()
            .map_err(|detail| failure(detail, "ownership"))?
    };
    if !emitter.reserve(2) {
        return Err(AgentStartError::Capacity { capacity: 256 });
    }
    let terminal = TerminalReservation {
        emitter: emitter.clone(),
        remaining: 2,
    };
    let handle_emitter = emitter.clone();
    let canonical_workspace =
        std::fs::canonicalize(&request.workspace).unwrap_or_else(|_| request.workspace.clone());
    let mut adopted_state: Option<(String, Value, Projection)> = None;
    let (pid, child, stdin, stdout, stderr) =
        if !catalog_only && let Some(host) = &config.process_host {
            let adopted = if let Some(native) = &resume {
                let key = AdoptionKey {
                    agent_key: KEY.to_owned(),
                    workspace: canonical_workspace.clone(),
                    native_session_id: native.session_id.0.clone(),
                };
                host.adopt_pipes(&key).ok().flatten()
            } else {
                None
            };
            if let Some(adopted) = adopted {
                let meta = adopted.meta;
                let state = &meta.agent_state;
                let parsed_home = state
                    .get("codex_home")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let parsed_baseline = state.get("settings_baseline").cloned();
                let parsed_projection = state
                    .get("thread_start_result")
                    .and_then(|res| Projection::new(&request.session.0, res).ok());
                if let (Some(home), Some(baseline), Some(projection)) =
                    (parsed_home, parsed_baseline, parsed_projection)
                {
                    adopted_state = Some((home, baseline, projection));
                }
                let hosted: Arc<dyn HostedProcess> = Arc::from(adopted.stdio.process);
                let pid = hosted.pid();
                let (stdin, stdout, stderr) = {
                    let _enter = runtime.enter();
                    match (
                        into_async_fd(adopted.stdio.stdin, Interest::WRITABLE),
                        into_async_fd(adopted.stdio.stdout, Interest::READABLE),
                        into_async_fd(adopted.stdio.stderr, Interest::READABLE),
                    ) {
                        (Ok(stdin), Ok(stdout), Ok(stderr)) => (stdin, stdout, stderr),
                        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                            let _ = hosted.close(200);
                            return Err(failure(error.to_string(), "pipes"));
                        }
                    }
                };
                (pid, ChildBacking::Supervised(hosted), stdin, stdout, stderr)
            } else {
                static SEQ: AtomicU64 = AtomicU64::new(1);
                let seq = SEQ.fetch_add(1, Ordering::Relaxed);
                let mut argv = vec![
                    config.executable.to_string_lossy().into_owned(),
                    "app-server".into(),
                    "--listen".into(),
                    "stdio://".into(),
                ];
                argv.extend(mcp_args.iter().cloned());
                let mut env = Vec::new();
                if let Some(home) = resume
                    .as_ref()
                    .and_then(|native| native.authority.as_ref())
                    .or(config.native_home.as_ref())
                {
                    env.push(("CODEX_HOME".into(), home.to_string_lossy().into_owned()));
                }
                env.extend(mcp_env.iter().cloned());
                let spec = PipesSpawnSpec {
                    id: format!("codex-{}-{seq}", std::process::id()),
                    label: format!("agent:codex:{}", request.session.0),
                    argv,
                    cwd: request.workspace.clone(),
                    env,
                    meta: AgentHandoffMeta {
                        schema: AGENT_HANDOFF_SCHEMA,
                        agent_key: KEY.to_owned(),
                        session_id: request.session.0.clone(),
                        workspace: canonical_workspace.clone(),
                        native_session_id: resume
                            .as_ref()
                            .map(|n| n.session_id.0.clone())
                            .unwrap_or_default(),
                        agent_state: Value::Null,
                    },
                };
                let stdio =
                    host.spawn_pipes(spec)
                        .map_err(|reason| AgentStartError::Unavailable {
                            reason: format!("Could not start Codex: {reason}"),
                            hint: Some("Install Codex or set MORINO_CODEX_PATH".into()),
                        })?;
                let hosted: Arc<dyn HostedProcess> = Arc::from(stdio.process);
                let pid = hosted.pid();
                let (stdin, stdout, stderr) = {
                    let _enter = runtime.enter();
                    match (
                        into_async_fd(stdio.stdin, Interest::WRITABLE),
                        into_async_fd(stdio.stdout, Interest::READABLE),
                        into_async_fd(stdio.stderr, Interest::READABLE),
                    ) {
                        (Ok(stdin), Ok(stdout), Ok(stderr)) => (stdin, stdout, stderr),
                        (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                            let _ = hosted.close(200);
                            return Err(failure(error.to_string(), "pipes"));
                        }
                    }
                };
                (pid, ChildBacking::Supervised(hosted), stdin, stdout, stderr)
            }
        } else {
            let mut command = std::process::Command::new(&config.executable);
            command
                .args(["app-server", "--listen", "stdio://"])
                .args(&mcp_args)
                .current_dir(&request.workspace)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0);
            for (key, value) in &mcp_env {
                command.env(key, value);
            }
            // Resume the captured native authority, not whichever home this later
            // Desktop process inherited. Initialization still verifies the response.
            if let Some(home) = resume
                .as_ref()
                .and_then(|native| native.authority.as_ref())
                .or(config.native_home.as_ref())
            {
                command.env("CODEX_HOME", home);
            }
            let mut child = command.spawn().map_err(|e| AgentStartError::Unavailable {
                reason: format!("Could not start Codex: {e}"),
                hint: Some("Install Codex or set MORINO_CODEX_PATH".into()),
            })?;
            let pid = child.id();
            let stdin = child.stdin.take().expect("piped stdin");
            let stdout = child.stdout.take().expect("piped stdout");
            let stderr = child.stderr.take().expect("piped stderr");
            let (stdin, stdout, stderr) = {
                let _enter = runtime.enter();
                match (
                    into_async_fd(stdin, Interest::WRITABLE),
                    into_async_fd(stdout, Interest::READABLE),
                    into_async_fd(stderr, Interest::READABLE),
                ) {
                    (Ok(stdin), Ok(stdout), Ok(stderr)) => (stdin, stdout, stderr),
                    (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                        terminate(pid);
                        let _ = child.wait();
                        return Err(failure(error.to_string(), "pipes"));
                    }
                }
            };
            (pid, ChildBacking::Local(child), stdin, stdout, stderr)
        };
    let is_adopted = adopted_state.is_some();
    let (adopted_home, adopted_baseline, adopted_projection) = match adopted_state {
        Some((home, baseline, projection)) => (Some(home), Some(baseline), Some(projection)),
        None => (None, None, None),
    };
    let initial_next = if is_adopted {
        let tick = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        100_000 + (tick & 0xFFFF) * 100
    } else {
        2
    };
    let wake = Arc::new(Notify::new());
    let (commands, receive) = mpsc::sync_channel(COMMAND_CAPACITY);
    let (catalog_requests, catalog_receive) = mpsc::sync_channel(1);
    let (subagent_commands, subagent_receive) = mpsc::sync_channel(16);
    let (replies, receive_replies) = mpsc::sync_channel(16);
    let workspace_write = config.workspace_write;
    let (started, startup) = mpsc::sync_channel(1);
    let physical = Arc::new(Physical::default());
    physical.running.store(true, Ordering::Release);
    *physical.admission.lock_or_recover() = true;
    let worker_physical = physical.clone();
    let timeout = config.startup_timeout;
    let worker_wake = wake.clone();
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let worker_done = done.clone();
    let worker = Worker {
        stdin: Some(stdin),
        stdout,
        stderr,
        wake: worker_wake,
        commands: receive,
        subagent_commands: subagent_receive,
        catalog_requests: catalog_receive,
        catalog_pending: HashMap::new(),
        subagents: crate::subagents::Tracker::default(),
        subagent_revision: 0,
        subagent_liveness_active: None,
        pending_subagent_refresh: HashMap::new(),
        pending_subagent_inspect: HashMap::new(),
        replies: receive_replies,
        workspace_write,
        permission_consumer,
        approvals: Vec::new(),
        emitter,
        physical: worker_physical.clone(),
        startup: Some(started),
        startup_deadline: Instant::now() + timeout,
        canonical_workspace,
        request,
        pid,
        child,
        exit: None,
        writes: VecDeque::new(),
        write_offset: 0,
        write_bytes: 0,
        stdout_buffer: vec![],
        first_prompt_accepted: is_adopted,
        stderr_tail: StderrTail::default(),
        output_eof: false,
        error_eof: false,
        projection: adopted_projection,
        settings_baseline: adopted_baseline,
        resume,
        codex_home: adopted_home,
        hydrate_seen: HashSet::new(),
        native_claim,
        catalog_only,
        deferred_frames: VecDeque::new(),
        deferred_bytes: 0,
        initialized: is_adopted,
        pending: HashMap::new(),
        skills: HashMap::new(),
        commands_revision: 0,
        skills_refresh: None,
        stale_skills_refreshes: VecDeque::new(),
        next: initial_next,
        forced: false,
        closing_at: None,
        transport_closed: None,
    };
    let mut guard = WorkerGuard {
        worker: Some(worker),
        terminal: Some(terminal),
        physical: worker_physical,
        done: worker_done,
    };
    let task = runtime.spawn(async move {
        let mut sigchld = tokio::signal::unix::signal(SignalKind::child()).ok();
        let outcome = match guard.worker.as_mut() {
            Some(worker) => worker.drive_async(sigchld.as_mut()).await,
            None => unreachable!("worker is initialized before task starts"),
        };
        guard.finalize(outcome, sigchld.as_mut()).await;
    });
    let handle = Handle {
        generation: 0,
        native: None,
        catalog_requests,
        subagent_commands,
        commands,
        replies,
        physical,
        emitter: handle_emitter,
        thread: Some(AsyncTaskHandle { handle: task, done }),
        wake,
    };
    Ok((handle, startup))
}
struct Pending {
    completion: Completion,
    requested: Option<SessionIntent>,
    settings_acked: bool,
    effective_settings: Option<Value>,
    settings_readback: Option<Value>,
    settings_baseline_before: Option<Value>,
    settings_model: Option<String>,
}
enum ApprovalKind {
    Decision,
    Permissions { permissions: Value, scope: String },
}
struct Approval {
    token: String,
    server_id: Value,
    turn: String,
    deadline: Instant,
    kind: ApprovalKind,
}
struct PendingWrite {
    bytes: Vec<u8>,
    server_request: Option<Value>,
}

// Do not tear a partially written JSONL frame in half. Before the first byte is
// written, server resolution revokes a queued reply just as it revokes the UI.
fn withdraw_server_reply(
    writes: &mut VecDeque<PendingWrite>,
    write_offset: usize,
    write_bytes: &mut usize,
    request_id: &Value,
) {
    let mut index = 0;
    writes.retain(|write| {
        let keep =
            (index == 0 && write_offset != 0) || write.server_request.as_ref() != Some(request_id);
        index += 1;
        if !keep {
            *write_bytes -= write.bytes.len();
        }
        keep
    });
}

struct Worker {
    stdin: Option<AsyncFd<PipeFd>>,
    stdout: AsyncFd<PipeFd>,
    stderr: AsyncFd<PipeFd>,
    wake: Arc<Notify>,
    commands: mpsc::Receiver<Command>,
    subagent_commands: mpsc::Receiver<super::SubagentCommand>,
    replies: mpsc::Receiver<ExtensionReply>,
    workspace_write: bool,
    approvals: Vec<Approval>,
    permission_consumer: Option<PermissionConsumer>,
    emitter: Emitter,
    physical: Arc<Physical>,
    startup: Option<mpsc::SyncSender<Result<Ready, AgentStartError>>>,
    catalog_requests: mpsc::Receiver<CatalogRequest>,
    catalog_pending: HashMap<String, (Instant, mpsc::SyncSender<Result<Value, String>>)>,
    subagents: crate::subagents::Tracker,
    subagent_revision: u64,
    subagent_liveness_active: Option<bool>,
    pending_subagent_refresh: HashMap<String, (Instant, Completion)>,
    pending_subagent_inspect: HashMap<
        String,
        (
            Instant,
            morino_domain::session::subagents::observation::ObservationInspectRequest,
            Completion,
        ),
    >,
    startup_deadline: Instant,
    canonical_workspace: PathBuf,
    request: AgentLaunchRequest,
    pid: u32,
    child: ChildBacking,
    exit: Option<Option<i32>>,
    writes: VecDeque<PendingWrite>,
    write_offset: usize,
    write_bytes: usize,
    stdout_buffer: Vec<u8>,
    first_prompt_accepted: bool,
    stderr_tail: StderrTail,
    output_eof: bool,
    error_eof: bool,
    projection: Option<Projection>,
    settings_baseline: Option<Value>,
    resume: Option<NativeSessionIdentity>,
    native_claim: Option<storage::Claim>,
    codex_home: Option<String>,
    hydrate_seen: HashSet<String>,
    catalog_only: bool,
    deferred_frames: VecDeque<(Value, usize)>,
    deferred_bytes: usize,
    initialized: bool,
    pending: HashMap<String, Pending>,
    skills: HashMap<String, String>,
    commands_revision: u64,
    skills_refresh: Option<(String, Instant)>,
    stale_skills_refreshes: VecDeque<String>,
    next: u64,
    forced: bool,
    closing_at: Option<Instant>,
    transport_closed: Option<Instant>,
}
impl Worker {
    fn queue(&mut self, value: Value) -> Result<(), String> {
        let mut bytes = serde_json::to_vec(&value).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        if bytes.len() > MAX_FRAME || self.write_bytes.saturating_add(bytes.len()) > WRITE_BYTES {
            return Err("Codex write capacity exceeded".into());
        }
        self.write_bytes += bytes.len();
        let server_request = (value.get("method").is_none()
            && (value.get("result").is_some() || value.get("error").is_some()))
        .then(|| value.get("id").cloned())
        .flatten();
        self.writes.push_back(PendingWrite {
            bytes,
            server_request,
        });
        Ok(())
    }
    fn response(&self, pending: Pending, result: Result<ResponsePayload, String>) -> bool {
        pending.completion.finish(result);
        true
    }
    fn session_events(&self, events: Vec<SessionEvent>) -> Result<(), String> {
        for event in events {
            if !self.emitter.event(AgentEvent::Session(event)) {
                return Err("Codex event capacity exceeded".into());
            }
        }
        Ok(())
    }
    fn close_transport(&mut self) {
        self.stdin.take();
        *self.physical.admission.lock_or_recover() = false;
        self.transport_closed
            .get_or_insert(Instant::now() + Duration::from_millis(100));
    }
    fn poll_exit(&mut self) -> Result<bool, String> {
        if self.exit.is_some() {
            return Ok(true);
        }
        if let Some(code) = self.child.try_wait_exit()? {
            self.exit = Some(code);
            return Ok(true);
        }
        Ok(false)
    }
    async fn drive_async(&mut self, mut sigchld: Option<&mut Signal>) -> Result<(), String> {
        if self.initialized {
            self.finish_startup()?;
        } else {
            self.queue(json!({
                "id": "initialize",
                "method": "initialize",
                "params": {
                    "clientInfo": {
                        "name": "codex-tui",
                        "title": "Codex",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "capabilities": {"experimentalApi": !self.catalog_only}
                }
            }))?;
        }
        loop {
            if self.child.is_handoff() {
                return Ok(());
            }
            self.poll_exit()?;
            let now = Instant::now();
            let stop = *self.physical.stop.lock_or_recover();
            if let Some(deadline) = stop {
                if self.closing_at.is_none() && !self.forced {
                    self.closing_at = Some(now + deadline.saturating_duration_since(now) / 2);
                    self.stdin.take();
                    self.writes.clear();
                    self.write_bytes = 0;
                }
                if !self.forced
                    && self
                        .closing_at
                        .is_some_and(|time| now >= time.min(deadline))
                    && !self.poll_exit()?
                {
                    if matches!(self.child, ChildBacking::Local(_)) {
                        terminate(self.pid);
                        self.forced = true;
                        self.closing_at = None;
                    } else {
                        self.forced = true;
                        return Ok(());
                    }
                }
            }
            if self.physical.stop.lock_or_recover().is_none() {
                for _ in 0..16 {
                    match self.replies.try_recv() {
                        Ok(reply) => self.approval_reply(reply)?,
                        Err(_) => break,
                    }
                }
                // Expiry denies each timed-out operation. "cancel" aborts the entire turn.
                self.close_expired_approvals(Instant::now())?;
            }
            let _ = self.poll_exit()?;
            let mut commands_processed = 0;
            for _ in 0..16 {
                if self.physical.stop.lock_or_recover().is_some() || self.transport_closed.is_some()
                {
                    break;
                }
                match self.commands.try_recv() {
                    Ok(command) => {
                        commands_processed += 1;
                        self.command(command)?;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                }
            }
            if !self.catalog_only
                && self.projection.is_some()
                && self.physical.stop.lock_or_recover().is_none()
                && self.transport_closed.is_none()
            {
                for _ in 0..16 {
                    match self.subagent_commands.try_recv() {
                        Ok(cmd) => {
                            commands_processed += 1;
                            self.subagent_command(cmd)?;
                        }
                        Err(_) => break,
                    }
                }
            }
            if self.catalog_only
                && self.initialized
                && let Ok(request) = self.catalog_requests.try_recv()
            {
                let id = format!("catalog-{}", self.next);
                self.next += 1;
                self.queue(json!({"id":id,"method":request.method,"params":request.params}))?;
                self.catalog_pending.insert(
                    id,
                    (Instant::now() + BACKGROUND_REQUEST_TIMEOUT, request.reply),
                );
            }
            let now = Instant::now();
            self.expire_subagent_requests(now);
            if self
                .catalog_pending
                .values()
                .any(|(deadline, _)| now >= *deadline)
            {
                return Err("Codex catalog request deadline exceeded".into());
            }
            if self
                .transport_closed
                .is_some_and(|deadline| now >= deadline)
                && !self.poll_exit()?
            {
                return Err("Codex closed its transport without exiting".into());
            }
            if self.startup.is_some() && now >= self.startup_deadline {
                return Err("Codex handshake deadline exceeded".into());
            }
            if self
                .skills_refresh
                .as_ref()
                .is_some_and(|(_, deadline)| now >= *deadline)
                && let Some((stale_id, _)) = self.skills_refresh.take()
            {
                if self.stale_skills_refreshes.len() >= MAX_STALE_SKILLS_REFRESHES {
                    self.stale_skills_refreshes.pop_front();
                }
                self.stale_skills_refreshes.push_back(stale_id);
            }
            let stderr_drained = if self.error_eof {
                true
            } else {
                self.read_stderr()?
            };
            let stdout_drained = if self.output_eof {
                true
            } else {
                self.read_stdout()?
            };
            if self.output_eof {
                self.close_transport();
            } else if self.stdin.is_some() && !self.writes.is_empty() {
                self.write_ready()?;
            }
            // Process exit is observed by try_wait(), not inferred from stdout EOF.
            // Drain immediately available bytes once, then abandon inherited pipes.
            if self.poll_exit()? {
                // A finite final drain preserves immediately available terminal
                // frames; inherited writers cannot keep this worker alive.
                for _ in 0..8 {
                    if self.output_eof {
                        break;
                    }
                    let _ = self.read_stdout()?;
                }
                if !self.output_eof {
                    self.emitter
                        .event(AgentEvent::Diagnostic(AgentDiagnostic::TruncatedTail));
                }
                return Ok(());
            }
            self.flush_due_subagent_inspections(Instant::now());
            if !stdout_drained || !stderr_drained || commands_processed == 16 {
                tokio::task::yield_now().await;
                continue;
            }
            let next = self
                .catalog_pending
                .values()
                .map(|(deadline, _)| *deadline)
                .chain(
                    self.pending_subagent_refresh
                        .values()
                        .map(|(deadline, _)| *deadline),
                )
                .chain(
                    self.pending_subagent_inspect
                        .values()
                        .map(|(deadline, _, _)| *deadline),
                )
                .chain(self.subagents.next_due_deadline(Duration::from_millis(100)))
                .chain(self.skills_refresh.as_ref().map(|(_, deadline)| *deadline))
                .chain(self.startup.is_some().then_some(self.startup_deadline))
                .chain(self.closing_at)
                .chain(self.transport_closed)
                .chain(self.approvals.iter().map(|approval| approval.deadline))
                .min();
            tokio::select! {
                () = self.wake.notified() => {}
                res = wait_readable(&self.stdout), if !self.output_eof => {
                    if let Ok(mut guard) = res {
                        guard.clear_ready();
                    }
                }
                res = wait_readable(&self.stderr), if !self.error_eof => {
                    if let Ok(mut guard) = res {
                        guard.clear_ready();
                    }
                }
                res = wait_writable(self.stdin.as_ref()), if self.stdin.is_some() && !self.writes.is_empty() => {
                    if let Ok(mut guard) = res {
                        if guard.ready().is_write_closed() || guard.ready().is_error() {
                            self.close_transport();
                        } else {
                            guard.clear_ready();
                        }
                    }
                }
                () = wait_child_signal(sigchld.as_deref_mut()) => {}
                () = wait_deadline(next), if next.is_some() => {}
            }
        }
    }
    fn write_ready(&mut self) -> Result<(), String> {
        while let (Some(stdin), Some(write)) = (self.stdin.as_ref(), self.writes.front()) {
            let bytes = &write.bytes;
            match (&stdin.get_ref().0).write(&bytes[self.write_offset..]) {
                Ok(0) => return Err("Codex stdin closed".into()),
                Ok(count) => {
                    self.write_offset += count;
                    self.write_bytes -= count;
                    if self.write_offset == bytes.len() {
                        self.writes.pop_front();
                        self.write_offset = 0;
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == ErrorKind::BrokenPipe => {
                    self.close_transport();
                    break;
                }
                Err(_) => return Err("Codex stdin failed".into()),
            }
        }
        Ok(())
    }
    fn read_stdout(&mut self) -> Result<bool, String> {
        let mut bytes = [0; 8192];
        // Bound each readiness drain; a noisy producer cannot starve stop.
        for _ in 0..128 {
            match (&self.stdout.get_ref().0).read(&mut bytes) {
                Ok(0) => {
                    self.output_eof = true;
                    if !self.stdout_buffer.is_empty() {
                        self.emitter
                            .event(AgentEvent::Diagnostic(AgentDiagnostic::TruncatedTail));
                    }
                    return Ok(true);
                }
                Ok(count) => self.stdout_buffer.extend_from_slice(&bytes[..count]),
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(true),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return Err("Codex stdout failed".into()),
            }
            while let Some(index) = self.stdout_buffer.iter().position(|byte| *byte == b'\n') {
                let bytes: Vec<_> = self.stdout_buffer.drain(..=index).collect();
                if bytes.len() > MAX_FRAME {
                    return Err("Codex frame exceeds bound".into());
                }
                let frame: Value =
                    serde_json::from_slice(&bytes).map_err(|_| "Malformed Codex JSON frame")?;
                self.frame(frame)?;
            }
            if self.stdout_buffer.len() > MAX_FRAME {
                return Err("Codex incomplete frame exceeds bound".into());
            }
        }
        Ok(false)
    }
    fn read_stderr(&mut self) -> Result<bool, String> {
        let mut bytes = [0; 4096];
        for _ in 0..16 {
            match (&self.stderr.get_ref().0).read(&mut bytes) {
                Ok(0) => {
                    self.error_eof = true;
                    return Ok(true);
                }
                Ok(count) => self.stderr_tail.push(&bytes[..count]),
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(true),
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return Err("Codex stderr failed".into()),
            }
        }
        Ok(false)
    }
    fn defer_frame(&mut self, frame: Value) -> Result<(), String> {
        let size = serde_json::to_vec(&frame)
            .map_err(|error| error.to_string())?
            .len();
        if size > MAX_HISTORY {
            return Ok(());
        }
        while self.deferred_frames.len() >= 256
            || self.deferred_bytes.saturating_add(size) > MAX_HISTORY
        {
            let Some((_, old_size)) = self.deferred_frames.pop_front() else {
                break;
            };
            self.deferred_bytes = self.deferred_bytes.saturating_sub(old_size);
        }
        self.deferred_bytes = self.deferred_bytes.saturating_add(size);
        self.deferred_frames.push_back((frame, size));
        Ok(())
    }
    fn frame(&mut self, frame: Value) -> Result<(), String> {
        if let Some(method) = frame["method"].as_str() {
            if !self.first_prompt_accepted
                && frame.get("id").is_none()
                && matches!(
                    method,
                    "warning" | "configWarning" | "log" | "log/message" | "notifications/message"
                )
            {
                return Ok(());
            }
            // The peer can send turn events before the turn/start response.
            // Keep them in wire order, without projecting a rejected first send.
            if !self.first_prompt_accepted
                && self.startup.is_none()
                && (method.starts_with("turn/")
                    || method.starts_with("item/")
                    || method == "serverRequest/resolved"
                    || protocol::token(&frame["params"]["turnId"]).is_some())
            {
                if self
                    .pending
                    .values()
                    .any(|request| request.completion.operation == SessionOperation::Prompt)
                {
                    return self.defer_frame(frame);
                }
                if self.resume.is_none() && frame.get("id").is_none() && method != "error" {
                    return Ok(());
                }
            }
            if frame.get("id").is_some() {
                if self.workspace_write
                    && !self.catalog_only
                    && self.startup.is_none()
                    && matches!(
                        method,
                        "item/commandExecution/requestApproval"
                            | "item/fileChange/requestApproval"
                            | "item/permissions/requestApproval"
                    )
                    && self.approvals.len() < MAX_PENDING_APPROVALS
                {
                    let projection = self
                        .projection
                        .as_ref()
                        .ok_or("approval without active thread")?;
                    let params = &frame["params"];
                    let turn = protocol::token(&params["turnId"])
                        .ok_or("approval has no turn identity")?;
                    if params["threadId"].as_str() != Some(&projection.thread)
                        || projection.turn.as_deref() != Some(turn)
                    {
                        return Err(
                            "Codex approval ownership does not match the active turn".into()
                        );
                    }
                    let token =
                        format!("codex-approval-{}-{}", self.emitter.generation(), self.next);
                    self.next += 1;
                    let (action, kind) = match method {
                        "item/commandExecution/requestApproval" => (
                            params["command"]
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| {
                                    "Command details unavailable; decline this request".into()
                                }),
                            ApprovalKind::Decision,
                        ),
                        "item/fileChange/requestApproval" => (
                            format!(
                                "File changes outside sandbox. Reason: {}",
                                params["reason"].as_str().unwrap_or("not supplied")
                            ),
                            ApprovalKind::Decision,
                        ),
                        "item/permissions/requestApproval" => {
                            let permissions = params
                                .get("permissions")
                                .filter(|value| value.is_object())
                                .cloned()
                                .ok_or("Codex permission request has invalid permissions")?;
                            let scope = match params.get("scope").and_then(Value::as_str) {
                                Some("session") => "session",
                                _ => "turn",
                            }
                            .to_owned();
                            let formatted = serde_json::to_string_pretty(&permissions)
                                .map_err(|error| error.to_string())?;
                            (
                                format!("Additional permissions ({scope}): {formatted}"),
                                ApprovalKind::Permissions { permissions, scope },
                            )
                        }
                        _ => unreachable!(),
                    };
                    let summary = format!(
                        "{}\nWorking directory: {}\nReason: {}",
                        action,
                        params["cwd"].as_str().unwrap_or("not supplied"),
                        params["reason"].as_str().unwrap_or("not supplied")
                    );
                    if summary.len() > 16 * 1024 {
                        return Err("Codex approval display exceeds bound".into());
                    }
                    let approval = Approval {
                        token: token.clone(),
                        server_id: frame["id"].clone(),
                        turn: turn.into(),
                        deadline: Instant::now() + Duration::from_secs(120),
                        kind,
                    };
                    if self.permission_consumer.is_some() {
                        self.approvals.push(approval);
                        return self.publish_permission(token, method, summary);
                    }
                    // Standalone hosts without a registered permission channel use the legacy dialog.
                    self.approvals.push(approval);
                    self.physical
                        .approvals
                        .lock_or_recover()
                        .insert(token.clone());
                    self.session_events(vec![SessionEvent::ExtensionRequest(
                        morino_domain::session::message::ExtensionRequest {
                            id: token,
                            method: morino_domain::session::message::ExtensionMethod::Confirm,
                            title: Some(summary),
                            message: None,
                            options: vec![],
                            placeholder: None,
                            prefill: None,
                            timeout_ms: Some(120000),
                            raw: frame.clone(),
                        },
                    )])?;
                    return Ok(());
                }
                let result = match method {
                    "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                        Some(
                            json!({"decision": if self.workspace_write { "decline" } else { "cancel" }}),
                        )
                    }
                    "item/permissions/requestApproval" => {
                        Some(json!({"permissions":{},"scope":"turn"}))
                    }
                    "mcpServer/elicitation/request" => Some(json!({"action":"cancel"})),
                    "item/tool/call" => Some(json!({"success":false,"contentItems":[]})),
                    _ => None,
                };
                self.queue(match result { Some(result) => json!({"id":frame["id"],"result":result}),
                    None => json!({"id":frame["id"],"error":{"code":-32601,"message":"Morino does not support this server request"}}) })?;
                if !self
                    .emitter
                    .event(AgentEvent::Diagnostic(AgentDiagnostic::Advisory {
                        code: "codex_request_refused".into(),
                        detail: format!("Unsupported Codex server request refused: {method}"),
                    }))
                {
                    return Err("Codex event capacity exceeded".into());
                }
                return Ok(());
            }
            // Thread/start can notify before its correlated response. Buffer
            // from the first frame, then validate against the confirmed owner.
            if self.startup.is_some() && !self.catalog_only {
                return self.defer_frame(frame);
            }
            if method == "serverRequest/resolved" {
                let params = &frame["params"];
                if protocol::token(&params["threadId"]).is_some()
                    && (params["requestId"].is_string()
                        || params["requestId"].is_i64()
                        || params["requestId"].is_u64())
                {
                    // A resolved request is already gone at the server: never
                    // reply again, and never coerce numeric IDs into strings.
                    if self.projection.as_ref().is_some_and(|projection| {
                        params["threadId"].as_str() == Some(&projection.thread)
                    }) {
                        withdraw_server_reply(
                            &mut self.writes,
                            self.write_offset,
                            &mut self.write_bytes,
                            &params["requestId"],
                        );
                        if let Some(index) = self
                            .approvals
                            .iter()
                            .position(|approval| approval.server_id == params["requestId"])
                        {
                            let approval = self.approvals.remove(index);
                            self.physical
                                .approvals
                                .lock_or_recover()
                                .remove(&approval.token);
                            self.resolve_approval(approval.token, false)?;
                        }
                    }
                    return Ok(());
                }
            }
            if method == "skills/changed" {
                if !self.catalog_only && self.projection.is_some() && self.skills_refresh.is_none()
                {
                    let id = format!("skills-{}", self.next);
                    self.next += 1;
                    self.queue(json!({
                        "id": id,
                        "method": "skills/list",
                        "params": {
                            "cwds": [self.request.workspace.to_string_lossy()],
                            "forceReload": true,
                        }
                    }))?;
                    self.skills_refresh = Some((id, Instant::now() + BACKGROUND_REQUEST_TIMEOUT));
                }
                return Ok(());
            }
            if let Some(owner) = self.projection.as_ref().map(|p| p.thread.clone()) {
                let notif_thread_id = frame["params"]["threadId"]
                    .as_str()
                    .or_else(|| frame["params"]["thread"]["id"].as_str());
                if let Some(tid) = notif_thread_id
                    && tid != owner
                    && (self.subagents.is_tracked(tid)
                        || (method == "thread/started"
                            && self
                                .subagents
                                .owns_child_thread_start(&owner, &frame["params"])))
                {
                    if self
                        .subagents
                        .on_child_notification(&owner, method, &frame["params"])
                    {
                        self.emit_subagent_snapshot(
                            morino_domain::session::subagents::observation::ObservationFreshness::Live,
                        );
                        self.flush_due_subagent_inspections(Instant::now());
                    }
                    return Ok(());
                }
                if notif_thread_id == Some(owner.as_str())
                    && matches!(method, "item/started" | "item/completed")
                {
                    if self
                        .subagents
                        .on_parent_item(&owner, &frame["params"]["item"])
                    {
                        self.emit_subagent_snapshot(
                            morino_domain::session::subagents::observation::ObservationFreshness::Live,
                        );
                        self.flush_due_subagent_inspections(Instant::now());
                    }
                    if frame["params"]["item"]["type"].as_str() == Some("subAgentActivity") {
                        return Ok(());
                    }
                }
            }
            if let Some(projection) = &mut self.projection {
                let events = projection.notification(method, &frame["params"])?;
                // Projection validates the frame first. A duplicate completion
                // for an earlier turn cannot revoke the current turn's dialog.
                if method == "turn/completed"
                    && frame["params"]["threadId"].as_str() == Some(&projection.thread)
                    && let Some(turn_id) = frame["params"]["turn"]["id"].as_str()
                {
                    self.close_turn_approvals(turn_id)?;
                }
                self.session_events(events)?;
                if method == "thread/settings/updated" && valid_thread_settings(&frame["params"]) {
                    self.observe_settings(&frame["params"])?;
                }
            } else if !self.emitter.event(AgentEvent::Unknown {
                origin: format!("codex.startup:{method}"),
                raw: frame.clone(),
            }) {
                return Err("Codex startup evidence capacity exceeded".into());
            }
            return Ok(());
        }
        let id = frame["id"]
            .as_str()
            .ok_or("Codex response has an unknown ID shape")?;
        if id == "initialize" {
            if self.projection.is_some() || self.initialized {
                return Err("duplicate Codex initialization response".into());
            }
            self.initialized = true;
            if frame.get("error").is_some() {
                return Err("Codex initialization refused".into());
            }
            let home = frame["result"]["codexHome"]
                .as_str()
                .ok_or("Codex omitted its native authority")?
                .to_owned();
            if !Path::new(&home).is_absolute()
                || self
                    .resume
                    .as_ref()
                    .and_then(|native| native.authority.as_ref())
                    .is_some_and(|expected| expected != Path::new(&home))
            {
                return Err("Codex native authority changed".into());
            }
            self.codex_home = Some(home.clone());
            self.queue(json!({"method":"initialized"}))?;
            if self.catalog_only {
                if let Some(startup) = self.startup.take() {
                    let _ = startup.send(Ok(Ready {
                        home: home.into(),
                        native: None,
                    }));
                }
                return Ok(());
            }
            let mut params = self.thread_policy_params();
            let method = if let Some(native) = &self.resume {
                params["threadId"] = json!(native.session_id.0);
                params["excludeTurns"] = json!(true);
                "thread/resume"
            } else {
                params["ephemeral"] = json!(false);
                // The invocation result precedes the exit of a yielded
                // command. Opt in to its exact call_id-bearing receipt.
                params["experimentalRawEvents"] = json!(true);
                "thread/start"
            };
            if let Some(model) = &self.request.selection.model {
                params["model"] = json!(model.id);
            }
            if let Some(effort) = &self.request.selection.thinking {
                if params.get("config").is_none() {
                    params["config"] = json!({});
                }
                params["config"]["model_reasoning_effort"] = json!(effort);
            }
            if let Some(mode) = self
                .request
                .selection
                .options
                .iter()
                .rev()
                .find(|change| change.id == MODE_OPTION)
            {
                if !self.workspace_write && mode.value != "readOnly" {
                    return Err("A read-only Codex host cannot widen the permission mode".into());
                }
                let (sandbox, approval) = match mode.value.as_str() {
                    "readOnly" => ("read-only", "never"),
                    "workspaceWrite" => ("workspace-write", "on-request"),
                    "dangerFullAccess" => ("danger-full-access", "never"),
                    _ => return Err("Unsupported Codex permission mode".into()),
                };
                params["sandbox"] = json!(sandbox);
                params["approvalPolicy"] = json!(approval);
                params["approvalsReviewer"] = json!("user");
            }
            self.queue(json!({"id":"thread-start","method":method,"params":params}))?;
            return Ok(());
        }
        if id == "thread-start" {
            if self.projection.is_some() {
                return Err("duplicate Codex startup response".into());
            }
            if frame.get("error").is_some() {
                return Err("Codex thread creation refused".into());
            }
            let result = &frame["result"];
            self.validate_effective_policy(result)?;
            if let Some(mode) = self
                .request
                .selection
                .options
                .iter()
                .rev()
                .find(|change| change.id == MODE_OPTION)
            {
                let expected = match mode.value.as_str() {
                    "readOnly" => ("readOnly", "never"),
                    "workspaceWrite" => ("workspaceWrite", "on-request"),
                    "dangerFullAccess" => ("dangerFullAccess", "never"),
                    _ => return Err("Unsupported Codex permission mode".into()),
                };
                if result["sandbox"]["type"].as_str() != Some(expected.0)
                    || result["approvalPolicy"].as_str() != Some(expected.1)
                    || result["approvalsReviewer"].as_str() != Some("user")
                {
                    return Err("Codex did not confirm the requested permission mode".into());
                }
            }
            let cwd = result["cwd"]
                .as_str()
                .ok_or("Codex omitted effective cwd")?;
            let expected = std::fs::canonicalize(&self.request.workspace)
                .map_err(|_| "Codex launch workspace is unavailable")?;
            if std::fs::canonicalize(cwd).as_ref().ok() != Some(&expected)
                || result["thread"]["cwd"]
                    .as_str()
                    .and_then(|path| std::fs::canonicalize(path).ok())
                    .as_ref()
                    != Some(&expected)
            {
                return Err("Codex returned a foreign working directory".into());
            }
            self.settings_baseline = Some(json!({
                "approvalPolicy":result["approvalPolicy"], "approvalsReviewer":result["approvalsReviewer"],
                "sandboxPolicy":result["sandbox"], "activePermissionProfile":result["activePermissionProfile"],
                "modelProvider":result["modelProvider"], "cwd":result["cwd"],
            }));
            let projection = Projection::new(&self.request.session.0, result)?;
            let native = storage::identity(
                Path::new(
                    self.codex_home
                        .as_deref()
                        .ok_or("missing native authority")?,
                ),
                &projection.thread,
            )?;
            if self
                .resume
                .as_ref()
                .is_some_and(|expected| expected != &native)
            {
                return Err("Codex resumed a different thread".into());
            }
            if self.native_claim.is_none() {
                self.native_claim = Some(storage::Claim::acquire(storage::claim_key(&native))?);
            }
            self.child.update_meta(AgentHandoffMeta {
                schema: AGENT_HANDOFF_SCHEMA,
                agent_key: KEY.to_owned(),
                session_id: self.request.session.0.clone(),
                workspace: self.canonical_workspace.clone(),
                native_session_id: native.session_id.0.clone(),
                agent_state: json!({
                    "codex_home": self.codex_home,
                    "settings_baseline": self.settings_baseline,
                    "thread_start_result": result,
                }),
            });
            self.projection = Some(projection);
            if self.request.resume.is_none() {
                return self.finish_startup();
            }
            // Establish terminal turn authority before admitting item snapshots.
            // A partial item in an externally active turn is not canonical history.
            self.queue(json!({"id":"hydrate-turns","method":"thread/turns/list","params":{"threadId":self.projection.as_ref().unwrap().thread,"sortDirection":"asc","itemsView":"notLoaded","limit":100}}))?;
            return Ok(());
        }
        if id == "hydrate-turns" {
            if frame.get("error").is_some() {
                return Err("Codex turn hydration refused".into());
            }
            let turns = frame["result"]["data"]
                .as_array()
                .ok_or("invalid Codex turn page")?;
            if turns.len() > 100 {
                return Err("Codex turn page exceeds bound".into());
            }
            let projection = self
                .projection
                .as_mut()
                .ok_or("no thread for turn hydration")?;
            for turn in turns {
                projection.hydrate_terminal_turn(turn)?;
            }
            let thread = projection.thread.clone();
            if let Some(cursor) = frame["result"]["nextCursor"].as_str() {
                if cursor.len() > 8192
                    || self.hydrate_seen.len() >= 100
                    || !self.hydrate_seen.insert(cursor.into())
                {
                    return Err("Codex turn cursor exceeds bound or repeated".into());
                }
                self.queue(json!({"id":"hydrate-turns","method":"thread/turns/list","params":{"threadId":thread,"sortDirection":"asc","itemsView":"notLoaded","limit":100,"cursor":cursor}}))?;
            } else {
                self.hydrate_seen.clear();
                self.queue(json!({"id":"hydrate","method":"thread/items/list","params":{"threadId":thread,"sortDirection":"asc","limit":100}}))?;
            }
            return Ok(());
        }
        if id == "hydrate" {
            if let Some(error) = frame.get("error") {
                return Err(format!(
                    "Codex history hydration refused: {}",
                    error["message"].as_str().unwrap_or("unknown error")
                ));
            }
            let records = frame["result"]["data"]
                .as_array()
                .ok_or("invalid Codex history page")?;
            if records.len() > 100 {
                return Err("Codex history page exceeds bound".into());
            }
            let projection = self
                .projection
                .as_mut()
                .ok_or("no thread for history hydration")?;
            for record in records {
                projection.hydrate_saved_record(record, None)?;
            }
            let thread = projection.thread.clone();
            if let Some(cursor) = frame["result"]["nextCursor"].as_str() {
                if cursor.len() > 8192
                    || self.hydrate_seen.len() >= 100
                    || !self.hydrate_seen.insert(cursor.into())
                {
                    return Err("Codex history cursor exceeds bound or repeated".into());
                }
                self.queue(json!({"id":"hydrate","method":"thread/items/list","params":{"threadId":thread,"sortDirection":"asc","limit":100,"cursor":cursor}}))?;
            } else {
                self.finish_startup()?;
            }
            return Ok(());
        }
        if let Some((_, reply)) = self.catalog_pending.remove(id) {
            let result = match frame.get("error") {
                Some(error) => Err(error["message"]
                    .as_str()
                    .unwrap_or("Codex catalog request refused")
                    .to_owned()),
                None => frame
                    .get("result")
                    .cloned()
                    .ok_or_else(|| "Codex catalog response omitted result".into()),
            };
            let _ = reply.send(result);
            return Ok(());
        }
        if let Some((_, completion)) = self.pending_subagent_refresh.remove(id) {
            if let Some(error) = frame.get("error") {
                completion.finish(Err(error["message"]
                    .as_str()
                    .unwrap_or("Codex subagent refresh refused")
                    .to_owned()));
            } else if let Some(owner) = self.projection.as_ref().map(|p| p.thread.clone()) {
                if let Some(data) = frame["result"]["data"].as_array() {
                    let changed = self.subagents.merge_thread_list(&owner, data);
                    if changed || self.subagents.observed() {
                        self.emit_subagent_snapshot(
                            morino_domain::session::subagents::observation::ObservationFreshness::Live,
                        );
                    }
                }
                completion.finish(Ok(ResponsePayload::Ack));
            } else {
                completion.finish(Err("Codex session is not initialized".into()));
            }
            return Ok(());
        }
        if let Some((_, request, completion)) = self.pending_subagent_inspect.remove(id) {
            if let Some(owner) = self.projection.as_ref().map(|p| p.thread.clone()) {
                let epoch = crate::subagents::epoch(&owner, self.emitter.generation());
                let run_id = request.target.identity.run_id.clone();
                let inspection = if let Some(error) = frame.get("error") {
                    if self.subagents.is_tracked(&run_id) {
                        let inspection = self.subagents.inspect_from_cache(
                            &request,
                            &owner,
                            &epoch,
                            self.subagent_revision,
                        );
                        if !self.subagents.is_terminal(&run_id) {
                            self.subagents.subscribe(request.clone(), Instant::now());
                        }
                        inspection
                    } else {
                        self.subagents.inspect_not_found(
                            &request,
                            &owner,
                            &epoch,
                            self.subagent_revision,
                            error["message"]
                                .as_str()
                                .unwrap_or("Codex subagent thread could not be read"),
                        )
                    }
                } else {
                    self.subagents
                        .seed_messages_from_thread(&run_id, &frame["result"]["thread"]);
                    let inspection = self.subagents.inspect_from_thread_read(
                        &request,
                        &owner,
                        &epoch,
                        self.subagent_revision,
                        &frame["result"]["thread"],
                    );
                    if !self.subagents.is_terminal(&run_id) && self.subagents.is_tracked(&run_id) {
                        self.subagents.subscribe(request.clone(), Instant::now());
                    }
                    inspection
                };
                let _ = self.emitter.event(AgentEvent::Session(
                    SessionEvent::Subagents(
                        morino_domain::session::subagents::SubagentEvent::Observation(
                            morino_domain::session::subagents::observation::ObservationEvent::Inspection(
                                Some(Box::new(inspection)),
                            ),
                        ),
                    ),
                ));
                completion.finish(Ok(ResponsePayload::Ack));
            } else {
                completion.finish(Err("Codex session is not initialized".into()));
            }
            return Ok(());
        }
        if self
            .skills_refresh
            .as_ref()
            .is_some_and(|(pending_id, _)| pending_id == id)
        {
            self.skills_refresh = None;
            if frame.get("error").is_none()
                && let Ok(inventory) = self.parse_skills_inventory(&frame["result"])
                && !self.emitter.event(AgentEvent::CommandsChanged(inventory))
            {
                return Err("Codex event capacity exceeded".into());
            }
            return Ok(());
        }
        if let Some(index) = self
            .stale_skills_refreshes
            .iter()
            .position(|stale_id| stale_id == id)
        {
            self.stale_skills_refreshes.remove(index);
            return Ok(());
        }
        let Some(pending) = self.pending.remove(id) else {
            return Err("Codex response ID is not pending".into());
        };
        if matches!(
            pending.completion.operation,
            SessionOperation::SetModel
                | SessionOperation::SetThinking
                | SessionOperation::SetOption
        ) {
            return self.settings_response(id, pending, &frame);
        }
        let result = if let Some(error) = frame.get("error") {
            if pending.completion.operation == SessionOperation::DiscoverCommands
                && error["code"].as_i64() == Some(-32601)
            {
                Ok(ResponsePayload::Commands(Ok(CommandInventory {
                    subagents: morino_agent_protocol::SubagentCapabilities {
                        refresh: true,
                        inspect: true,
                        steer: false,
                    },
                    ..CommandInventory::default()
                })))
            } else {
                if pending.completion.operation == SessionOperation::Prompt
                    && !self.first_prompt_accepted
                {
                    self.deferred_frames.clear();
                    self.deferred_bytes = 0;
                }
                Err(error["message"]
                    .as_str()
                    .unwrap_or("Codex request refused")
                    .to_owned())
            }
        } else {
            match pending.completion.operation {
                SessionOperation::Prompt => {
                    let is_steer = matches!(
                        &pending.requested,
                        Some(SessionIntent::Prompt {
                            delivery: PromptDelivery::Steer,
                            ..
                        })
                    );
                    if is_steer {
                        protocol::token(&frame["result"]["turnId"])
                            .or_else(|| protocol::token(&frame["result"]["turn"]["id"]))
                            .ok_or("missing accepted Codex turn ID")?;
                        pending
                            .completion
                            .finish(Ok(ResponsePayload::Prompt { queued: false }));
                        return Ok(());
                    }
                    protocol::token(&frame["result"]["turn"]["id"])
                        .ok_or("missing accepted Codex turn ID")?;
                    // The correlated receipt must precede every visible first-turn event.
                    pending
                        .completion
                        .finish(Ok(ResponsePayload::Prompt { queued: false }));
                    self.first_prompt_accepted = true;
                    while let Some((notification, _)) = self.deferred_frames.pop_front() {
                        self.frame(notification)?;
                    }
                    self.deferred_bytes = 0;
                    let events = self
                        .projection
                        .as_mut()
                        .ok_or("Codex is not initialized")?
                        .accepted_turn(&frame["result"])?;
                    return self.session_events(events);
                }
                SessionOperation::Abort => Ok(ResponsePayload::Ack),
                SessionOperation::RenameSession => {
                    if let Some(SessionIntent::RenameSession { name }) = &pending.requested {
                        self.projection
                            .as_mut()
                            .ok_or("no Codex thread")?
                            .selection
                            .session_name = name.clone();
                        self.session_events(vec![SessionEvent::SessionInfoChanged {
                            name: name.clone(),
                        }])?;
                    }
                    Ok(ResponsePayload::Ack)
                }
                SessionOperation::ReadThinkingLevels => {
                    let data = frame["result"]["data"]
                        .as_array()
                        .ok_or("invalid Codex model list")?;
                    let current = self
                        .projection
                        .as_ref()
                        .and_then(|p| p.selection.model.as_ref())
                        .ok_or("no effective model")?;
                    let model = data
                        .iter()
                        .find(|model| model["model"].as_str() == Some(&current.id))
                        .ok_or("effective model is absent from catalog")?;
                    let efforts = model["supportedReasoningEfforts"]
                        .as_array()
                        .ok_or("model has no reasoning metadata")?;
                    let levels = efforts
                        .iter()
                        .map(|effort| {
                            effort["reasoningEffort"]
                                .as_str()
                                .map(ThinkingLevel::from)
                                .ok_or("invalid reasoning level".to_owned())
                        })
                        .collect();
                    Ok(ResponsePayload::ThinkingLevels(levels))
                }
                SessionOperation::ReadSelection | SessionOperation::ReadModels => {
                    let data = frame["result"]["data"]
                        .as_array()
                        .ok_or("invalid Codex model list")?;
                    if data.len() > 512 || frame["result"]["nextCursor"].as_str().is_some() {
                        Err("Codex model list exceeds this adapter's bounded first page".into())
                    } else if pending.completion.operation == SessionOperation::ReadSelection {
                        let _ = self.update_options(
                            Some(
                                data.iter()
                                    .map(protocol::model)
                                    .collect::<Result<Vec<_>, _>>()?,
                            ),
                            false,
                        )?;
                        Ok(ResponsePayload::Selection(Ok(self
                            .projection
                            .as_ref()
                            .ok_or("missing Codex thread")?
                            .selection
                            .clone())))
                    } else {
                        Ok(ResponsePayload::Models(
                            data.iter().map(protocol::model).collect::<Result<_, _>>(),
                        ))
                    }
                }
                SessionOperation::DiscoverCommands => {
                    let inventory = self.parse_skills_inventory(&frame["result"])?;
                    if !self
                        .emitter
                        .event(AgentEvent::CommandsChanged(inventory.clone()))
                    {
                        return Err("Codex event capacity exceeded".into());
                    }
                    Ok(ResponsePayload::Commands(Ok(inventory)))
                }
                _ => Err("unexpected Codex operation response".into()),
            }
        };
        if !self.response(pending, result) {
            return Err("Codex response queue capacity exceeded".into());
        }
        Ok(())
    }
    fn finish_startup(&mut self) -> Result<(), String> {
        let startup = self.startup.take();
        let result = (|| {
            while let Some((notification, _)) = self.deferred_frames.pop_front() {
                if self
                    .projection
                    .as_ref()
                    .is_some_and(|projection| projection.hydration_covers(&notification))
                {
                    continue;
                }
                self.frame(notification)?;
            }
            self.deferred_bytes = 0;
            storage::identity(
                Path::new(
                    self.codex_home
                        .as_deref()
                        .ok_or("missing native authority")?,
                ),
                &self
                    .projection
                    .as_ref()
                    .ok_or("missing native thread")?
                    .thread,
            )
        })();
        if let Some(startup) = startup {
            let _ = startup.send(
                result
                    .clone()
                    .map(|native| Ready {
                        home: native.authority.clone().expect("Codex authority"),
                        native: Some(native),
                    })
                    .map_err(|detail| failure(detail, "hydrate")),
            );
        }
        result.map(|_| ())
    }
    fn parse_skills_inventory(&mut self, result: &Value) -> Result<CommandInventory, String> {
        let data = result["data"]
            .as_array()
            .ok_or("invalid Codex skills list")?;
        let mut commands = Vec::new();
        let mut seen = HashSet::new();
        let mut paths = HashMap::new();
        'outer: for entry in data {
            let Some(skills) = entry["skills"].as_array() else {
                continue;
            };
            for skill in skills {
                if skill["enabled"].as_bool() == Some(false) {
                    continue;
                }
                let Some(name) = protocol::token(&skill["name"]) else {
                    continue;
                };
                if name.chars().any(char::is_whitespace) || !seen.insert(name.to_owned()) {
                    continue;
                }
                let description = skill["interface"]["shortDescription"]
                    .as_str()
                    .or_else(|| skill["shortDescription"].as_str())
                    .or_else(|| skill["description"].as_str())
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(|text| truncate_utf8(text, MAX_SKILL_DESCRIPTION_BYTES));
                let source = match skill["scope"].as_str() {
                    Some(scope) if !scope.is_empty() && scope.len() <= 256 => {
                        format!("codex:{scope}")
                    }
                    _ => "codex".into(),
                };
                if let Some(path) = skill["path"].as_str().filter(|path| !path.is_empty()) {
                    paths.insert(name.to_owned(), path.to_owned());
                }
                commands.push(AgentCommand {
                    name: name.to_owned(),
                    description,
                    input_hint: None,
                    source,
                });
                if commands.len() >= 4096 {
                    break 'outer;
                }
            }
        }
        self.commands_revision = self.commands_revision.saturating_add(1);
        let inventory = CommandInventory {
            revision: Some(self.commands_revision),
            commands,
            subagents: morino_agent_protocol::SubagentCapabilities {
                refresh: true,
                inspect: true,
                steer: false,
            },
        }
        .normalized()?;
        self.skills = paths;
        Ok(inventory)
    }
    fn matched_skill<'a>(&'a self, text: &str) -> Option<(&'a str, &'a str)> {
        let rest = text.trim_start().strip_prefix('/')?;
        let name = rest.split_whitespace().next()?;
        self.skills
            .get_key_value(name)
            .map(|(skill, path)| (skill.as_str(), path.as_str()))
    }
    pub(super) fn close_approval_entry(
        &mut self,
        approval: Approval,
        timed_out: bool,
    ) -> Result<(), String> {
        self.physical
            .approvals
            .lock_or_recover()
            .remove(&approval.token);
        let decision = if timed_out || self.permission_consumer.is_some() {
            "decline"
        } else {
            "cancel"
        };
        let result = match approval.kind {
            ApprovalKind::Decision => json!({"decision": decision}),
            ApprovalKind::Permissions { .. } => json!({"permissions": {}, "scope": "turn"}),
        };
        self.queue(json!({"id": approval.server_id, "result": result}))?;
        self.resolve_approval(approval.token, timed_out)?;
        Ok(())
    }
    fn close_expired_approvals(&mut self, now: Instant) -> Result<(), String> {
        let mut expired = Vec::new();
        let mut index = 0;
        while index < self.approvals.len() {
            if now >= self.approvals[index].deadline {
                expired.push(self.approvals.remove(index));
            } else {
                index += 1;
            }
        }
        for approval in expired {
            self.close_approval_entry(approval, true)?;
        }
        Ok(())
    }
    fn close_turn_approvals(&mut self, turn_id: &str) -> Result<(), String> {
        let mut closing = Vec::new();
        let mut index = 0;
        while index < self.approvals.len() {
            if self.approvals[index].turn == turn_id {
                closing.push(self.approvals.remove(index));
            } else {
                index += 1;
            }
        }
        for approval in closing {
            self.close_approval_entry(approval, false)?;
        }
        Ok(())
    }
    fn approval_reply(&mut self, reply: ExtensionReply) -> Result<(), String> {
        let Some(index) = self
            .approvals
            .iter()
            .position(|approval| approval.token == reply.id)
        else {
            return Ok(());
        };
        let approval = self.approvals.remove(index);
        self.physical
            .approvals
            .lock_or_recover()
            .remove(&approval.token);
        let valid = self
            .projection
            .as_ref()
            .is_some_and(|projection| projection.turn.as_deref() == Some(&approval.turn))
            && Instant::now() < approval.deadline;
        let result = match approval.kind {
            ApprovalKind::Decision => {
                let decision = if valid {
                    match reply.answer {
                        ExtensionAnswer::Confirmed(true) => "accept",
                        ExtensionAnswer::Confirmed(false) => "decline",
                        _ => "cancel",
                    }
                } else {
                    "decline"
                };
                json!({"decision": decision})
            }
            ApprovalKind::Permissions { permissions, scope } => {
                if valid && matches!(reply.answer, ExtensionAnswer::Confirmed(true)) {
                    json!({"permissions": permissions, "scope": scope})
                } else {
                    json!({"permissions": {}, "scope": "turn"})
                }
            }
        };
        self.queue(json!({"id": approval.server_id, "result": result}))?;
        self.session_events(vec![SessionEvent::ExtensionRequestResolved {
            id: approval.token,
        }])
    }
    fn emit_subagent_snapshot(
        &mut self,
        freshness: morino_domain::session::subagents::observation::ObservationFreshness,
    ) {
        let Some(owner) = self.projection.as_ref().map(|p| p.thread.clone()) else {
            return;
        };
        let next_rev = self.subagent_revision.saturating_add(1);
        let epoch = crate::subagents::epoch(&owner, self.emitter.generation());
        if let Some(snapshot) = self.subagents.snapshot(&owner, &epoch, next_rev, freshness) {
            let active = freshness
                != morino_domain::session::subagents::observation::ObservationFreshness::Disconnected
                && snapshot.active_executions > 0;
            self.subagent_revision = next_rev;
            let _ = self
                .emitter
                .event(AgentEvent::Session(SessionEvent::Subagents(
                    morino_domain::session::subagents::SubagentEvent::Observation(
                        morino_domain::session::subagents::observation::ObservationEvent::Snapshot(
                            Some(snapshot),
                        ),
                    ),
                )));
            if self.subagent_liveness_active != Some(active)
                && (active || self.subagent_liveness_active.is_some())
            {
                self.subagent_liveness_active = Some(active);
                let _ = self
                    .emitter
                    .event(AgentEvent::Session(SessionEvent::SessionLiveness(
                        morino_domain::session::subagents::SessionLiveness {
                            active,
                            subagents_registered: true,
                        },
                    )));
            }
        }
    }
    fn expire_subagent_requests(&mut self, now: Instant) {
        let expired_refresh: Vec<String> = self
            .pending_subagent_refresh
            .iter()
            .filter_map(|(id, (deadline, _))| (now >= *deadline).then(|| id.clone()))
            .collect();
        for id in expired_refresh {
            if let Some((_, completion)) = self.pending_subagent_refresh.remove(&id) {
                completion.finish(Err("Codex subagent refresh timed out".into()));
            }
        }
        let expired_inspect: Vec<String> = self
            .pending_subagent_inspect
            .iter()
            .filter_map(|(id, (deadline, _, _))| (now >= *deadline).then(|| id.clone()))
            .collect();
        for id in expired_inspect {
            if let Some((_, request, completion)) = self.pending_subagent_inspect.remove(&id) {
                if let Some(owner) = self.projection.as_ref().map(|p| p.thread.clone()) {
                    let epoch = crate::subagents::epoch(&owner, self.emitter.generation());
                    let run_id = request.target.identity.run_id.clone();
                    let inspection = if self.subagents.is_tracked(&run_id) {
                        let inspection = self.subagents.inspect_from_cache(
                            &request,
                            &owner,
                            &epoch,
                            self.subagent_revision,
                        );
                        if !self.subagents.is_terminal(&run_id) {
                            self.subagents.subscribe(request.clone(), Instant::now());
                        }
                        inspection
                    } else {
                        self.subagents.inspect_not_found(
                            &request,
                            &owner,
                            &epoch,
                            self.subagent_revision,
                            "Codex subagent inspection timed out",
                        )
                    };
                    let _ = self.emitter.event(AgentEvent::Session(
                        SessionEvent::Subagents(
                            morino_domain::session::subagents::SubagentEvent::Observation(
                                morino_domain::session::subagents::observation::ObservationEvent::Inspection(
                                    Some(Box::new(inspection)),
                                ),
                            ),
                        ),
                    ));
                }
                completion.finish(Err("Codex subagent inspection timed out".into()));
            }
        }
    }
    fn flush_due_subagent_inspections(&mut self, now: Instant) {
        let Some(owner) = self.projection.as_ref().map(|p| p.thread.clone()) else {
            return;
        };
        let epoch = crate::subagents::epoch(&owner, self.emitter.generation());
        let inspections = self.subagents.take_due_inspections(
            now,
            Duration::from_millis(100),
            &owner,
            &epoch,
            self.subagent_revision,
        );
        for inspection in inspections {
            let _ = self
                .emitter
                .event(AgentEvent::Session(SessionEvent::Subagents(
                morino_domain::session::subagents::SubagentEvent::Observation(
                    morino_domain::session::subagents::observation::ObservationEvent::Inspection(
                        Some(Box::new(inspection)),
                    ),
                ),
            )));
        }
    }
    fn subagent_command(&mut self, cmd: super::SubagentCommand) -> Result<(), String> {
        if let super::SubagentCommand::Unsubscribe { request_id } = cmd {
            self.subagents.unsubscribe(&request_id);
            return Ok(());
        }
        let Some(owner) = self.projection.as_ref().map(|p| p.thread.clone()) else {
            let completion = match cmd {
                super::SubagentCommand::Refresh { completion }
                | super::SubagentCommand::Inspect { completion, .. } => completion,
                super::SubagentCommand::Unsubscribe { .. } => unreachable!(),
            };
            completion.finish(Err("Codex session is not initialized".into()));
            return Ok(());
        };
        let id = format!("subagent-{}", self.next);
        self.next += 1;
        let deadline = Instant::now() + BACKGROUND_REQUEST_TIMEOUT;
        match cmd {
            super::SubagentCommand::Unsubscribe { .. } => unreachable!(),
            super::SubagentCommand::Refresh { completion } => {
                self.queue(json!({
                    "id": id,
                    "method": "thread/list",
                    "params": {
                        "ancestorThreadId": owner,
                        "sourceKinds": [
                            "subAgent",
                            "subAgentReview",
                            "subAgentCompact",
                            "subAgentThreadSpawn",
                            "subAgentOther"
                        ],
                        "limit": 64
                    }
                }))?;
                self.pending_subagent_refresh
                    .insert(id, (deadline, completion));
            }
            super::SubagentCommand::Inspect {
                request,
                completion,
            } => {
                self.queue(json!({
                    "id": id,
                    "method": "thread/read",
                    "params": {
                        "threadId": request.target.identity.run_id,
                        "includeTurns": true
                    }
                }))?;
                self.pending_subagent_inspect
                    .insert(id, (deadline, request, completion));
            }
        }
        Ok(())
    }
    fn command(&mut self, command: Command) -> Result<(), String> {
        if self.catalog_only {
            let pending = Pending {
                completion: command.completion,
                requested: None,
                settings_acked: false,
                effective_settings: None,
                settings_readback: None,
                settings_baseline_before: None,
                settings_model: None,
            };
            if !matches!(command.intent, SessionIntent::ReadModels) {
                pending
                    .completion
                    .finish(Err("Catalog connection accepts only model reads".into()));
                return Ok(());
            }
            let id = format!("request-{}", self.next);
            self.next += 1;
            self.queue(
                json!({"id":id,"method":"model/list","params":{"limit":512,"includeHidden":false}}),
            )?;
            self.pending.insert(id, pending);
            return Ok(());
        }
        if let SessionIntent::DecidePermission { request, decision } = command.intent {
            return self.decide_permission(request, decision, command.completion);
        }
        let projection = self.projection.as_ref().ok_or("Codex is not initialized")?;
        let pending = Pending {
            completion: command.completion,
            requested: Some(command.intent.clone()),
            settings_acked: false,
            effective_settings: None,
            settings_baseline_before: self.settings_baseline.clone(),
            settings_model: projection.selection.model.as_ref().map(|m| m.id.clone()),
            settings_readback: match &command.intent {
                SessionIntent::SetModel { model }
                    if projection
                        .selection
                        .model
                        .as_ref()
                        .is_some_and(|actual| actual.identity() == *model) =>
                {
                    Some(json!({"model":model.id,"effort":projection.selection.thinking_level}))
                }
                SessionIntent::SetThinking { level }
                    if projection.selection.thinking_level.as_ref() == Some(level) =>
                {
                    Some(
                        json!({"model":projection.selection.model.as_ref().map(|m| &m.id),"effort":level}),
                    )
                }
                _ => None,
            },
        };
        let settings_pending = self.pending.values().any(|p| {
            matches!(
                p.completion.operation,
                SessionOperation::SetModel
                    | SessionOperation::SetThinking
                    | SessionOperation::SetOption
            )
        });
        let immediate = match &command.intent {
            SessionIntent::SetModel { .. }
            | SessionIntent::SetThinking { .. }
            | SessionIntent::SetOption(_)
            | SessionIntent::Prompt { .. }
                if settings_pending =>
            {
                Some(Err(
                    "Codex effective settings confirmation is still pending".into(),
                ))
            }
            SessionIntent::SetModel { model } if model.provider != "codex" => Some(Err(
                "Codex cannot select a model owned by another agent".into(),
            )),
            SessionIntent::SetModel { .. }
            | SessionIntent::SetThinking { .. }
            | SessionIntent::SetOption(_)
                if self
                    .pending
                    .values()
                    .any(|p| p.completion.operation == SessionOperation::Prompt) =>
            {
                Some(Err("Codex turn acceptance is still unresolved".into()))
            }
            SessionIntent::SetModel { .. }
            | SessionIntent::SetThinking { .. }
            | SessionIntent::SetOption(_)
            | SessionIntent::RenameSession { .. }
                if projection.turn.is_some() =>
            {
                matches!(command.intent, SessionIntent::RenameSession { .. })
                    .then_some(Err("Codex rename requires a settled turn".into()))
            }
            SessionIntent::SetOption(change)
                if !self.workspace_write
                    || change.id != policy::MODE
                    || !self.settings_baseline.as_ref().is_some_and(|baseline| {
                        policy::option(baseline).accepts(&change.value)
                    }) =>
            {
                Some(Err("Unsupported Codex permission mode".into()))
            }
            SessionIntent::SetOption(change)
                if self
                    .settings_baseline
                    .as_ref()
                    .is_some_and(|settings| policy::mode(settings) == change.value) =>
            {
                Some(Ok(ResponsePayload::Ack))
            }
            SessionIntent::ReadSelection
                if projection.selection.settings.is_some() || !self.workspace_write =>
            {
                Some(Ok(ResponsePayload::Selection(Ok(projection
                    .selection
                    .clone()))))
            }
            SessionIntent::ReadHistory { anchor } => Some(
                projection
                    .history(match anchor {
                        HistoryAnchor::Head => None,
                        HistoryAnchor::After(id) => Some(id),
                    })
                    .map(|batch| ResponsePayload::History(Some(batch))),
            ),
            SessionIntent::Abort
                if projection.turn.is_none()
                    && self
                        .pending
                        .values()
                        .any(|p| p.completion.operation == SessionOperation::Prompt) =>
            {
                Some(Err(
                    "Codex turn acceptance is still unresolved; interruption is not confirmed"
                        .into(),
                ))
            }
            SessionIntent::Abort if projection.turn.is_none() => Some(Ok(ResponsePayload::Ack)),
            SessionIntent::Prompt {
                delivery: PromptDelivery::Steer,
                ..
            } if projection.turn.is_none()
                || self
                    .pending
                    .values()
                    .any(|p| p.completion.operation == SessionOperation::Prompt) =>
            {
                Some(Err("Codex turn is not active for steering".into()))
            }
            SessionIntent::Prompt {
                delivery: PromptDelivery::Steer,
                ..
            } => None,
            SessionIntent::Prompt { .. }
                if projection.turn.is_some()
                    || self
                        .pending
                        .values()
                        .any(|p| p.completion.operation == SessionOperation::Prompt) =>
            {
                Some(Err("Codex turn is already active".into()))
            }
            _ => None,
        };
        if let Some(result) = immediate {
            if !self.response(pending, result) {
                return Err("Codex response queue capacity exceeded".into());
            }
            return Ok(());
        }
        if self.pending.len() >= COMMAND_CAPACITY {
            if !self.response(pending, Err("Codex request capacity reached".into())) {
                return Err("Codex response queue capacity exceeded".into());
            }
            return Ok(());
        }
        let (method, params) = match command.intent {
            SessionIntent::Prompt {
                text,
                images,
                delivery,
            } => {
                let mut input = vec![json!({"type":"text","text":text})];
                if let Some((name, path)) = self.matched_skill(&text) {
                    input.push(json!({"type":"skill","name":name,"path":path}));
                }
                input.extend(images.iter().map(|image|json!({"type":"image","url":format!("data:{};base64,{}",image.mime_type,image.data)})));
                if delivery == PromptDelivery::Steer {
                    (
                        "turn/steer",
                        json!({"threadId":projection.thread,"expectedTurnId":projection.turn,"input":input}),
                    )
                } else {
                    (
                        "turn/start",
                        json!({"threadId":projection.thread,"input":input}),
                    )
                }
            }
            SessionIntent::DiscoverCommands => (
                "skills/list",
                json!({"cwds":[self.request.workspace.to_string_lossy()]}),
            ),
            SessionIntent::Abort => (
                "turn/interrupt",
                json!({"threadId":projection.thread,"turnId":projection.turn}),
            ),
            SessionIntent::ReadSelection
            | SessionIntent::ReadModels
            | SessionIntent::ReadThinkingLevels => {
                ("model/list", json!({"limit":512,"includeHidden":false}))
            }
            SessionIntent::SetModel { model } => (
                "thread/settings/update",
                json!({"threadId":projection.thread,"model":model.id}),
            ),
            SessionIntent::SetThinking { level } => (
                "thread/settings/update",
                json!({"threadId":projection.thread,"effort":level}),
            ),
            SessionIntent::SetOption(change) => (
                "thread/settings/update",
                policy::update(&projection.thread, &change.value),
            ),
            SessionIntent::RenameSession { name } => (
                "thread/name/set",
                json!({"threadId":projection.thread,"name":name.unwrap_or_default()}),
            ),
            _ => {
                self.response(pending, Err("Codex intent is unsupported".into()));
                return Ok(());
            }
        };
        let id = format!("request-{}", self.next);
        self.next += 1;
        self.queue(json!({"id":id,"method":method,"params":params}))?;
        self.pending.insert(id, pending);
        Ok(())
    }
}

#[cfg(test)]
mod mcp_tests {
    use morino_agent_protocol::BuiltinMcpServer;

    use super::mcp_launch_overrides;

    #[test]
    fn mcp_launch_overrides_emit_toml_config_and_env() {
        let (empty_args, empty_env) = mcp_launch_overrides(&[]);
        assert!(empty_args.is_empty());
        assert!(empty_env.is_empty());

        let (args, env) = mcp_launch_overrides(&[BuiltinMcpServer {
            name: "morino".into(),
            url: "http://127.0.0.1:43210/mcp".into(),
            bearer_token: "tok-xyz".into(),
        }]);
        assert_eq!(
            args,
            vec![
                "-c",
                r#"mcp_servers.morino.url="http://127.0.0.1:43210/mcp""#,
                "-c",
                r#"mcp_servers.morino.bearer_token_env_var="MORINO_MCP_TOKEN""#,
                "-c",
                "mcp_servers.morino.enabled=true",
            ]
        );
        assert_eq!(env, vec![("MORINO_MCP_TOKEN".into(), "tok-xyz".into())]);
    }
}
